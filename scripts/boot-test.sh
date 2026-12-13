#!/bin/sh
# Bootet lemOS ohne Bildschirm in QEMU und prüft:
#   1. dass der Kernel startet, der Timer tickt ("lemOS: boot ok") und alle
#      CPUs anlaufen (TEST_CPUS, auf x86_64 sind es 4),
#   2. dass die Shell Tastendrücke annimmt und "echo" ausführt,
#   3. dass der Quanten-Simulator einen Bell-Zustand erzeugt und 16 Qubits
#      in den Speicher passen,
#   4. dass das virtuelle QPU einen GHZ-Schaltkreis korrekt kompiliert
#      (Fidelity 1) und als Job ausführt,
#   5. dass mem und ps funktionieren und der QPU-Dienst qpud einen Job im
#      Hintergrund rechnet, während die Shell weiter Eingaben annimmt
#      (präemptives Multitasking),
#   6. Stresstest: ein verrauschter QPU-Job verteilt seine Shots auf alle
#      CPUs, und alle CPUs sind beim Scheduler angemeldet,
#   7. dass die History mit der Pfeiltaste den letzten Befehl zurückholt,
#   8. dass "reboot" den Rechner neu startet (QEMU beendet sich dann wegen
#      -no-reboot von selbst).
#
# Aufruf: scripts/boot-test.sh <qemu> <qemu-optionen...>
# (wird von "make test" aufgerufen)
#
# Umgebungsvariablen (setzt das Makefile je nach Architektur):
#   TEST_INPUT=keyboard  Tasten über die PS/2-Tastatur (QEMU-Befehl sendkey)
#   TEST_INPUT=serial    Tasten über die serielle Konsole (z. B. RISC-V)
#   TEST_CPUS=N          so viele CPUs müssen anlaufen

set -u
TEST_INPUT=${TEST_INPUT:-keyboard}
TEST_CPUS=${TEST_CPUS:-4}
LOG=build/serial.log
MONITOR=build/monitor.fifo
SERIAL=build/serial

rm -f "$LOG" "$MONITOR" "$SERIAL.in" "$SERIAL.out"
mkfifo "$MONITOR"

if [ "$TEST_INPUT" = serial ]; then
    # Die serielle Schnittstelle hängt an zwei FIFOs: .in zum Tippen, .out
    # zum Mitlesen.
    mkfifo "$SERIAL.in" "$SERIAL.out"
    "$@" -display none -chardev pipe,id=serial,path="$SERIAL" -serial chardev:serial \
        -monitor stdio <"$MONITOR" >/dev/null &
    qemu=$!
    # Erst den Monitor öffnen, sonst wartet QEMU ewig auf seine Eingabe.
    exec 3>"$MONITOR"
    cat "$SERIAL.out" >"$LOG" &
    exec 4>"$SERIAL.in"
else
    # Über den QEMU-Monitor können wir Tasten "drücken" (sendkey).
    "$@" -display none -serial file:"$LOG" -monitor stdio <"$MONITOR" >/dev/null &
    qemu=$!
    exec 3>"$MONITOR"
fi

finish() {
    exec 3>&-
    [ "$TEST_INPUT" = serial ] && exec 4>&-
    kill "$qemu" 2>/dev/null
    rm -f "$MONITOR" "$SERIAL.in" "$SERIAL.out"
    cat "$LOG" 2>/dev/null
    echo
    echo "$1"
    exit "$2"
}

# Wartet bis zu $2 Sekunden (sonst 30) darauf, dass $1 in der seriellen
# Ausgabe steht.
wait_for() {
    for _ in $(seq "${2:-30}"); do
        grep -q "$1" "$LOG" 2>/dev/null && return 0
        sleep 1
    done
    return 1
}

# Mit UEFI-Firmware (RISC-V) dauert der Start länger.
wait_for "lemOS: boot ok" 90 || finish "Boot-Test fehlgeschlagen: Kernel startet nicht." 1
grep -q "SMP: $TEST_CPUS of $TEST_CPUS CPU" "$LOG" \
    || finish "Boot-Test fehlgeschlagen: nicht alle $TEST_CPUS CPUs starten." 1

# Tippt die Tasten $@ (Namen wie beim QEMU-Befehl sendkey). Über die
# serielle Konsole werden sie in Zeichen übersetzt. Damit dieselben
# Tastenfolgen überall passen, tauschen wir dort y und z wie das deutsche
# Tastaturlayout der PS/2-Tastatur.
type_keys() {
    for key in "$@"; do
        if [ "$TEST_INPUT" = serial ]; then
            case "$key" in
                spc) printf ' ' ;;
                ret) printf '\r' ;;
                up) printf '\033[A' ;;
                down) printf '\033[B' ;;
                y) printf 'z' ;;
                z) printf 'y' ;;
                *) printf '%s' "$key" ;;
            esac >&4
            sleep 0.05
        else
            echo "sendkey $key" >&3
            sleep 0.2
        fi
    done
}

wait_for "lemsh> " || finish "Boot-Test fehlgeschlagen: Shell startet nicht." 1
type_keys e c h o spc h a l l o ret
wait_for "^hallo" || finish "Boot-Test fehlgeschlagen: Tastatur oder echo funktioniert nicht." 1

# Version, Architektur und Commit, aus dem gebaut wurde.
type_keys v e r s i o n ret
wait_for "^lemOS [0-9.]* (.*, commit [0-9a-f]\{7\}" || finish "Boot-Test fehlgeschlagen: version zeigt keine Version." 1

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

# Zwei QPU-Geräte hinter derselben Schnittstelle: Auf dem idealen Simulator
# (qpu1) kommen bei GHZ nur |000000> und |111111> heraus.
type_keys q p u spc d e v i c e s ret
wait_for "qpu1  ideal-sim" || finish "Boot-Test fehlgeschlagen: qpu devices zeigt die Geräte nicht." 1
type_keys q p u spc u s e spc 1 ret
wait_for "Jobs now go to qpu1" || finish "Boot-Test fehlgeschlagen: qpu use 1 klappt nicht." 1
type_keys q p u spc r u n spc 1 0 0 0 ret
wait_for "^Job 2: 1000 shots" || finish "Boot-Test fehlgeschlagen: der ideale Simulator rechnet nicht." 1
sleep 1
sed -n '/^Job 2: 1000 shots/,/^Took/p' "$LOG" | grep '|[01]*>' | grep -v '|000000>\||111111>' \
    && finish "Boot-Test fehlgeschlagen: der ideale Simulator liefert falsche Ergebnisse." 1
type_keys q p u spc u s e spc 0 ret
wait_for "Jobs now go to qpu0" || finish "Boot-Test fehlgeschlagen: qpu use 0 klappt nicht." 1

# Speicher und Tasks.
type_keys m e m ret
wait_for "^  free " || finish "Boot-Test fehlgeschlagen: mem zeigt keinen Speicher an." 1
type_keys m e m spc t e s t ret
wait_for "^Buddy allocator ok" || finish "Boot-Test fehlgeschlagen: der Buddy-Allocator besteht seinen Selbsttest nicht." 1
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
type_keys q p u spc w a i t spc 3 ret
wait_for "^Job 3: 10000 shots" || finish "Boot-Test fehlgeschlagen: der Hintergrund-Job wird nicht fertig." 1

# Stresstest: 400 verrauschte Shots, verteilt auf einen Task je CPU. Danach
# muss jede CPU beim Scheduler angemeldet sein.
type_keys q p u spc r u n spc 4 0 0 ret
wait_for "^Job 4: 400 shots" || finish "Boot-Test fehlgeschlagen: der Stresstest wird nicht fertig." 1
wait_for "^Took " || finish "Boot-Test fehlgeschlagen: der Stresstest wird nicht fertig." 1

# Qubit-Bereiche: Drei Bell-Jobs auf einmal laufen gleichzeitig auf
# getrennten Bereichen des Chips. Nacheinander bekämen alle dieselben,
# besten Qubits.
type_keys q p u spc d e m o spc b e l l ret
wait_for "^Loaded: h 0; cx 0 1[^;]*$" || finish "Boot-Test fehlgeschlagen: qpu demo bell klappt nicht." 1
type_keys q p u spc s u b m i t spc 1 0 0 0 0 spc 3 ret
wait_for "^Jobs 5-7 queued" || finish "Boot-Test fehlgeschlagen: mehrere Jobs auf einmal einreichen klappt nicht." 1
type_keys q p u spc e x e c ret
wait_for "job(s) done in" 60 || finish "Boot-Test fehlgeschlagen: die Bell-Jobs werden nicht fertig." 1
type_keys q p u spc j o b s ret
wait_for "job   7 on qpu0.*done, qubits" || finish "Boot-Test fehlgeschlagen: qpu jobs zeigt die Qubits nicht." 1
regions=$(grep -a "job   [567] on qpu0.*done, qubits" "$LOG" | sed 's/.*qubits//' | sort -u | wc -l)
# Ob der dritte Job noch daneben passt, hängt von der Kalibrierung ab; ist
# kein Platz, wartet er und bekommt danach wieder die besten Qubits.
[ "$regions" -ge 2 ] || finish "Boot-Test fehlgeschlagen: die Jobs liefen nicht auf getrennten Qubit-Bereichen." 1

# Kalibrierung: qcald hält die Werte jedes Qubits aktuell.
type_keys q p u spc c a l i b ret
wait_for "^Calibration of qpu0" || finish "Boot-Test fehlgeschlagen: qpu calib zeigt keine Kalibrierung." 1

# Echtzeit-Rückkopplung: Teleportation mit Entscheidung im Kernel klappt
# meistens, mit dem Umweg über die Cloud nur noch zufällig.
type_keys q p u spc t e l e p o r t spc 3 0 0 ret
wait_for "^  cloud .*arrived correctly" 120 || finish "Boot-Test fehlgeschlagen: qpu teleport wird nicht fertig." 1
grep -aq "^  kernel .*arrived correctly *[89][0-9]\." "$LOG" \
    || finish "Boot-Test fehlgeschlagen: Teleportation mit Kernel-Rückkopplung klappt nicht." 1

# Fehlerkorrektur: Das logische Qubit mit Kernel-Decoder hält |1> besser
# als ein einzelnes physisches Qubit.
type_keys q p u spc q e c spc 1 0 spc 3 0 0 ret
wait_for "^Error correction wins\|^The physical qubit wins" 120 || finish "Boot-Test fehlgeschlagen: qpu qec wird nicht fertig." 1
grep -aq "^Error correction wins" "$LOG" \
    || finish "Boot-Test fehlgeschlagen: das logische Qubit ist nicht besser als das physische." 1
type_keys p s ret
wait_for "idle/$((TEST_CPUS - 1))" || finish "Boot-Test fehlgeschlagen: ps zeigt nicht alle CPUs." 1
for cpu in $(seq 0 $((TEST_CPUS - 1))); do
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
wait_for "^   2  version" || finish "Boot-Test fehlgeschlagen: history zeigt die Befehle nicht." 1

type_keys r e b o o t ret
for _ in $(seq 10); do
    kill -0 "$qemu" 2>/dev/null || break
    sleep 1
done
kill -0 "$qemu" 2>/dev/null && finish "Boot-Test fehlgeschlagen: reboot startet nicht neu." 1

finish "Boot-Test bestanden." 0
