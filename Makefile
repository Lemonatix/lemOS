# lemOS – Build und Start
#
#   make          baut den Kernel und das bootfähige Image (build/lemos-x86_64.iso)
#   make run      startet lemOS in QEMU (Fenster + serielle Ausgabe im Terminal)
#   make run-nox  startet lemOS ohne Fenster, nur mit serieller Ausgabe
#   make test     bootet headless und prüft Start, Shell und Neustart
#   make clean    räumt build/ und kernel/target/ auf
#
# Andere Architektur: ARCH=riscv64 oder ARCH=aarch64 davor, z. B. "make ARCH=riscv64 test".

ARCH    ?= x86_64
PROFILE ?= release
LIMINE_BRANCH := v11.x-binary

BUILD  := build
LIMINE := $(BUILD)/limine
ISO    := $(BUILD)/lemos-$(ARCH).iso

INSTALL_HINT := Installieren unter Ubuntu/Debian/WSL: sudo apt install qemu-system-x86 qemu-system-misc qemu-efi-riscv64 qemu-system-arm qemu-efi-aarch64 xorriso git make gcc, unter macOS: brew install qemu xorriso

ifeq ($(ARCH),x86_64)
    TARGET      := x86_64-lemos
    TARGET_FLAG := --target x86_64-lemos.json
    EFI_FILE    := BOOTX64.EFI
    QEMU        := qemu-system-x86_64
    QEMU_FLAGS  := -M q35 -m 256M -smp 4 -cdrom $(ISO) -no-reboot
    # Tasten kommen über die PS/2-Tastatur (QEMU-Befehl sendkey).
    TEST_INPUT  := keyboard
    TEST_CPUS   := 4
else ifeq ($(ARCH),riscv64)
    TARGET      := riscv64gc-unknown-none-elf
    TARGET_FLAG := --target $(TARGET)
    EFI_FILE    := BOOTRISCV64.EFI
    QEMU        := qemu-system-riscv64
    # UEFI-Firmware für RISC-V (Paket qemu-efi-riscv64), Limine startet als UEFI-Programm.
    RISCV_FIRMWARE ?= /usr/share/qemu-efi-riscv64/RISCV_VIRT_CODE.fd
    # acpi=off: Limine liest die CPU-Eigenschaften dann aus dem Device Tree.
    QEMU_FLAGS  := -M virt,acpi=off -m 256M -smp 1 -no-reboot \
        -drive if=pflash,unit=0,format=raw,readonly=on,file=$(RISCV_FIRMWARE) \
        -drive if=pflash,unit=1,format=raw,file=$(BUILD)/riscv64-vars.fd \
        -drive if=none,id=boot,format=raw,file=$(ISO) -device virtio-blk-device,drive=boot
    # Tasten kommen über die serielle Konsole.
    TEST_INPUT  := serial
    TEST_CPUS   := 1
else ifeq ($(ARCH),aarch64)
    TARGET      := aarch64-unknown-none
    TARGET_FLAG := --target $(TARGET)
    EFI_FILE    := BOOTAA64.EFI
    QEMU        := qemu-system-aarch64
    # UEFI-Firmware für ARM (Paket qemu-efi-aarch64), Limine startet als UEFI-Programm.
    AARCH64_FIRMWARE ?= /usr/share/AAVMF/AAVMF_CODE.no-secboot.fd
    # -nic none: ohne Netzwerkkarte braucht QEMU kein Option-ROM (Paket ipxe-qemu).
    QEMU_FLAGS  := -M virt,acpi=off -cpu cortex-a72 -m 256M -smp 1 -no-reboot -nic none \
        -drive if=pflash,unit=0,format=raw,readonly=on,file=$(AARCH64_FIRMWARE) \
        -drive if=pflash,unit=1,format=raw,file=$(BUILD)/aarch64-vars.fd \
        -drive if=none,id=boot,format=raw,file=$(ISO) -device virtio-blk-device,drive=boot
    TEST_INPUT  := serial
    TEST_CPUS   := 1
else
    $(error Unbekannte Architektur '$(ARCH)'. Moeglich: x86_64, riscv64, aarch64)
endif

KERNEL      := kernel/target/$(TARGET)/$(PROFILE)/lemos-kernel
CARGO_FLAGS := $(if $(filter release,$(PROFILE)),--release,) $(TARGET_FLAG)

# Bricht mit einer klaren Meldung ab, wenn ein benötigtes Programm fehlt.
need = @command -v $(1) >/dev/null 2>&1 || { echo "Fehler: '$(1)' wurde nicht gefunden. $(2)"; exit 1; }

.PHONY: all kernel iso run run-nox test clean firmware FORCE

all: iso

kernel:
	$(call need,cargo,Rust installieren: https://rustup.rs)
	cd kernel && cargo build $(CARGO_FLAGS)

# Limine wird beim ersten Build als fertige Binärversion heruntergeladen.
$(LIMINE)/limine:
	$(call need,git,$(INSTALL_HINT))
	$(call need,cc,$(INSTALL_HINT))
	rm -rf $(LIMINE)
	git clone https://github.com/limine-bootloader/limine.git --branch=$(LIMINE_BRANCH) --depth=1 $(LIMINE)
	$(MAKE) -C $(LIMINE)

iso: $(ISO)

# Ein Image für BIOS und UEFI. Auf x86_64 bootet es auf beiden Wegen, auf
# anderen Architekturen gibt es nur UEFI.
$(ISO): kernel $(LIMINE)/limine boot/limine.conf
	$(call need,xorriso,$(INSTALL_HINT))
	rm -rf $(BUILD)/iso_root
	mkdir -p $(BUILD)/iso_root/boot/limine $(BUILD)/iso_root/EFI/BOOT
	cp $(KERNEL) $(BUILD)/iso_root/boot/lemos-kernel
	cp boot/limine.conf $(LIMINE)/limine-bios.sys $(LIMINE)/limine-bios-cd.bin \
	   $(LIMINE)/limine-uefi-cd.bin $(BUILD)/iso_root/boot/limine/
	cp $(LIMINE)/$(EFI_FILE) $(BUILD)/iso_root/EFI/BOOT/
	xorriso -as mkisofs -R -r -J -b boot/limine/limine-bios-cd.bin \
		-no-emul-boot -boot-load-size 4 -boot-info-table -hfsplus \
		-apm-block-size 2048 --efi-boot boot/limine/limine-uefi-cd.bin \
		-efi-boot-part --efi-boot-image --protective-msdos-label \
		$(BUILD)/iso_root -o $@ 2>/dev/null
	$(LIMINE)/limine bios-install $@ 2>/dev/null

# Die UEFI-Firmware braucht eine beschreibbare Datei für ihre Variablen.
firmware:
ifeq ($(ARCH),riscv64)
	@test -f $(RISCV_FIRMWARE) || { echo "Fehler: UEFI-Firmware $(RISCV_FIRMWARE) fehlt. $(INSTALL_HINT)"; exit 1; }
	@test -f $(BUILD)/riscv64-vars.fd || truncate -s 32M $(BUILD)/riscv64-vars.fd
endif
ifeq ($(ARCH),aarch64)
	@test -f $(AARCH64_FIRMWARE) || { echo "Fehler: UEFI-Firmware $(AARCH64_FIRMWARE) fehlt. $(INSTALL_HINT)"; exit 1; }
	@test -f $(BUILD)/aarch64-vars.fd || truncate -s 64M $(BUILD)/aarch64-vars.fd
endif

run: iso firmware
	$(call need,$(QEMU),$(INSTALL_HINT))
	$(QEMU) $(QEMU_FLAGS) -serial stdio

run-nox: iso firmware
	$(call need,$(QEMU),$(INSTALL_HINT))
	$(QEMU) $(QEMU_FLAGS) -display none -serial stdio

# Bootet lemOS ohne Bildschirm und prüft Start, Shell und Neustart.
test: iso firmware
	$(call need,$(QEMU),$(INSTALL_HINT))
	@TEST_INPUT=$(TEST_INPUT) TEST_CPUS=$(TEST_CPUS) scripts/boot-test.sh $(QEMU) $(QEMU_FLAGS)

clean:
	rm -rf $(BUILD)
	cd kernel && cargo clean
