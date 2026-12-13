#!/bin/sh
# Bootet lemOS ohne Bildschirm in QEMU und prüft:
#   1. dass der Kernel startet, der Timer tickt ("lemOS: boot ok") und alle
#      4 CPUs anlaufen (QEMU mit -smp 4),
#   2. dass die Shell Tastendrücke annimmt und "echo" ausführt,
#   3. dass der Quanten-Simulator einen Bell-Zustand erzeugt und 16 Qubits
#      in den Speicher passen,
#   4. dass das virtuelle QPU einen GHZ-Schaltkreis korrekt kompiliert
#      (Fidelity 1) und als Job ausführt,
#   5. dass mem und ps funktionieren und der QPU-Dienst qpud einen Job im
#      Hintergrund rechnet, während die Shell weiter Eingaben annimmt
#      (präemptives Multitasking),
#   6. Stresstest: ein verrauschter QPU-Job verteilt seine Shots auf alle
#      4 CPUs, und alle CPUs sind beim Scheduler angemeldet,
#   7. dass die History mit der Pfeiltaste den letzten Befehl zurückholt,
#   8. dass "reboot" den Rechner neu startet (QEMU beendet sich dann wegen
#      -no-reboot von selbst).
#
# Aufruf: scripts/boot-test.sh <qemu> <qemu-optionen...>
# (wird von "make test" aufgerufen)

set -u
LOG=build/serial.log
MONITOR=build/monitor.fifo

rm -f "$LOG" "$MONITOR"
mkfifo "$MONITOR"

# Über den QEMU-Monitor können wir Tasten "drücken" (sendkey).
"$@" -display none -serial file:"$LOG" -monitor stdio <"$MONITOR" >/dev/null &
qemu=$!
exec 3>"$MONITOR"

finish() {
    exec 3>&-
    kill "$qemu" 2>/dev/null
    rm -f "$MONITOR"
    cat "$LOG" 2>/dev/null
    echo
    echo "$1"
    exit "$2"
}

# Wartet bis zu 30 Sekunden darauf, dass $1 in der seriellen Ausgabe steht.
wait_for() {
    for _ in $(seq 30); do
        grep -q "$1" "$LOG" 2>/dev/null && return 0
        sleep 1
    done
    return 1
}

wait_for "lemOS: boot ok" || finish "Boot-Test fehlgeschlagen: Kernel startet nicht." 1
grep -q "SMP: 4 of 4 CPU" "$LOG" || finish "Boot-Test fehlgeschlagen: nicht alle 4 CPUs starten." 1

# Tippt die Tasten $@ (Namen wie beim QEMU-Befehl sendkey).
type_keys() {
    for key in "$@"; do
        echo "sendkey $key" >&3
        sleep 0.2
    done
}

wait_for "lemsh> " || finish "Boot-Test fehlgeschlagen: Shell startet nicht." 1
type_keys e c h o spc h a l l o ret
wait_for "^hallo" || finish "Boot-Test fehlgeschlagen: Tastatur oder echo funktioniert nicht." 1

# Bell-Zustand: |00> und |11> mit je 50 %.
type_keys q spc b e l l ret
wait_for "|11>  +0.7071" || finish "Boot-Test fehlgeschlagen: q bell liefert keinen Bell-Zustand." 1

# 16 Qubits, alle in Überlagerung, dann messen.
type_keys q spc i n i t spc 1 6 ret
wait_for "16 qubits ready" || finish "Boot-Test fehlgeschlagen: 16 Qubits passen nicht in den Speicher." 1
type_keys q spc h spc 1 5 ret q spc m e a s u r e ret
wait_for "Result: |" || finish "Boot-Test fehlgeschlagen: Messung über 16 Qubits klappt nicht." 1

# GHZ auf dem virtuellen QPU. Achtung, deutsches Tastaturlayout: Die Taste
# "y" liefert ein "z", also tippt "g h y" das Wort "ghz".
type_keys q p u spc d e m o spc g h y ret
wait_for "Loaded: h 0" || finish "Boot-Test fehlgeschlagen: qpu demo ghz klappt nicht." 1
type_keys q p u spc c o m p a r e ret
wait_for "ideal circuit: 1.000000" || finish "Boot-Test fehlgeschlagen: der QPU-Compiler verändert das Ergebnis." 1
type_keys q p u spc r u n ret
wait_for "^Took " || finish "Boot-Test fehlgeschlagen: qpu run liefert kein Ergebnis." 1

# Speicher und Tasks.
type_keys m e m ret
wait_for "^  free " || finish "Boot-Test fehlgeschlagen: mem zeigt keinen Speicher an." 1
type_keys p s ret
wait_for "qpud" || finish "Boot-Test fehlgeschlagen: ps zeigt den QPU-Dienst nicht." 1

# Ein Job im Hintergrund: Während qpud rechnet, muss die Shell antworten.
# 10000 Shots, damit der Job lange genug läuft, um ihn mit ps zu sehen.
type_keys q p u spc s u b m i t spc 1 0 0 0 0 ret
wait_for "queued, qpud" || finish "Boot-Test fehlgeschlagen: qpu submit klappt nicht." 1
type_keys p s ret
# qpud verteilt die Shots auf Hilfs-Tasks (qpu-shots), die rechnen jetzt.
wait_for "\(ready\|running\) .*qpu-shots" || finish "Boot-Test fehlgeschlagen: der QPU-Job rechnet nicht im Hintergrund." 1
type_keys e c h o spc n e b e n b e i ret
wait_for "^nebenbei" || finish "Boot-Test fehlgeschlagen: die Shell hängt, während qpud rechnet." 1
type_keys q p u spc w a i t spc 2 ret
wait_for "^Job 2: 10000 shots" || finish "Boot-Test fehlgeschlagen: der Hintergrund-Job wird nicht fertig." 1

# Stresstest: 400 verrauschte Shots, verteilt auf 4 Tasks, die der Scheduler
# auf die 4 CPUs verteilt. Danach muss jede CPU beim Scheduler angemeldet sein.
type_keys q p u spc r u n spc 4 0 0 ret
wait_for "^Job 3: 400 shots" || finish "Boot-Test fehlgeschlagen: der Stresstest wird nicht fertig." 1
wait_for "^Took " || finish "Boot-Test fehlgeschlagen: der Stresstest wird nicht fertig." 1
type_keys p s ret
wait_for "idle/3" || finish "Boot-Test fehlgeschlagen: ps zeigt nicht alle CPUs." 1
for cpu in 0 1 2 3; do
    grep -q "^ *[0-9]*  [a-z:]* *$cpu .* idle/$cpu" "$LOG" \
        || finish "Boot-Test fehlgeschlagen: CPU $cpu ist nicht beim Scheduler angemeldet." 1
done

# History: Pfeil hoch holt "ps" zurück, Enter führt es noch einmal aus.
before=$(grep -c "PID  STATE" "$LOG")
type_keys up ret
sleep 1
after=$(grep -c "PID  STATE" "$LOG")
[ "$after" -gt "$before" ] || finish "Boot-Test fehlgeschlagen: Pfeil hoch holt den letzten Befehl nicht zurück." 1
# Deutsches Layout: Die Taste "z" liefert ein "y".
type_keys h i s t o r z ret
wait_for "^   1  echo hallo" || finish "Boot-Test fehlgeschlagen: history zeigt die Befehle nicht." 1

type_keys r e b o o t ret
for _ in $(seq 10); do
    kill -0 "$qemu" 2>/dev/null || break
    sleep 1
done
kill -0 "$qemu" 2>/dev/null && finish "Boot-Test fehlgeschlagen: reboot startet nicht neu." 1

finish "Boot-Test bestanden." 0
