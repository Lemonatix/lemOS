# 🍋 lemOS

**lemOS** is a <code>lightweight</code>, <code>efficient</code> and <code>modular</code> operating system — inspired by science, lemons, and minimalism.  
Created originally by [Lemonatix](https://github.com/Lemonatix) lemOS blends playful aesthetics with a powerful, customizable UNIX-like core.

> _"From Lemaître to Lemon — the Big Bang of your desktop experience."_

---

## Features

- Science-inspired design principles (clean, fundamental, extensible)
- Lightweight and fast boot process
- Modular kernel architecture *(planned)*
- Custom lemon-themed UI and branding

---

## Project Structure

```plaintext
lemOS/
├── kernel/           # Core kernel code (WIP or custom)
├── userland/         # Shell, drivers, user programs
├── docs/             # Documentation (licensed under CC BY 4.0)
├── assets/           # Icons, wallpapers, and logo
├── scripts/          # Build tools and install scripts
├── LICENSE           # Software license (GNU GPL 3.0)
└── LICENSE-DOCS      # Documentation & assets license (CC BY 4.0)
```

## Why “lemOS”?
The name is inspired by my username <code>Lem</code>onatix, as well as 

<code>Lem</code>aître, henceforth honoring the father of the Big Bang Theory with the OS.

## Roadmap
 - Minimal bootable system
   - [x] boot via Limine into a Rust kernel and print text
   - [x] interrupts, timer and keyboard (German layout)
   - [x] memory management (heap)
 - Kernel core (see [docs/architecture.md](docs/architecture.md))
   - [x] architecture layer `arch/` so the core can be ported to ARM and RISC-V
   - [x] physical memory: buddy allocator with contiguous blocks of 4 KiB to 4 MiB (`mem`, `mem test`)
   - [x] Local APIC timer and I/O APIC instead of the old 8259 PIC, CPUs found via ACPI
   - [x] preemptive round-robin scheduler with kernel tasks and guarded stacks
   - [x] start the other CPUs (SMP), all of them run tasks
   - [x] noisy QPU jobs spread their shots over all CPUs
   - [x] SSE2 floating point in the kernel (own target `kernel/x86_64-lemos.json`), the quantum simulator is about 8 times faster
   - [ ] user mode, system calls and programs
   - [x] port to riscv64: boots in QEMU (`virt`) with the shell, the scheduler and the quantum stack
   - [x] port to aarch64: boots in QEMU (`virt`, Cortex-A72) with GICv2, the generic timer, the PL011 UART, the shell, the scheduler and the quantum stack
   - [ ] riscv64 and aarch64: more cores (SMP), device interrupts (PLIC / GIC SPIs), graphics console
 - Lemon shell (lemsh)
   - [x] help, clear, echo, reboot
   - [x] mem, ps, uptime, sysinfo, sleep
   - [x] history, arrow keys up/down
 - Quantum
   - [x] state-vector simulator with up to 16 qubits (lemsh command `q`)
   - [x] virtual QPU device: 4x4 qubit grid, native gates, compiler with routing, noise, job queue (lemsh command `qpu`)
   - [x] QPU managed by the kernel like a device, with its own service task `qpud` that runs jobs in the background
   - [x] driver interface `QpuBackend`: devices `qpu0` (simulated chip with noise) and `qpu1` (ideal simulator) are interchangeable (`qpu devices`, `qpu use N`)
   - [x] qubits as a managed resource: the kernel splits the chip into regions, so several jobs run side by side on one QPU, with a free qubit between them against crosstalk (`qpu regions`, `qpu submit SHOTS COPIES`)
   - [x] noise-aware placement: every qubit and coupler has its own, drifting error rates; jobs go to the best free qubits (`qpu compile` shows where and the estimated success)
   - [x] calibration service `qcald`: recalibrates qubits that drifted or got old in the background, but never qubits a job is using (`qpu calib`)
   - [x] dynamic circuits with real-time feedback: `measure Q BIT`, `reset`, `if BIT x|z Q`, `delay`; decisions run in the kernel next to the device (`qpu feedback kernel|user|cloud`, `qpu teleport` shows the difference)
   - [x] error correction as a kernel service: distance-3 repetition code with a kernel decoder that uses the syndrome history (`qpu qec`: logical qubit vs. physical qubit)
   - [ ] surface code (needs more qubits than the simulator has today), logical qubits as the default for programs
 - Filesystem and basic I/O
 - GUI prototype
 - Package manager (lemonpkg?)
 - Optional science-themed wallpapers & Easter eggs

## License
- Code: Licensed under the GNU General Public License v3.0 (see [LICENSE](LICENSE)).
- Documentation & assets: Licensed under CC BY 4.0 (see [LICENSE-DOCS](LICENSE-DOCS)).

## Contributing
Pull requests are welcome! If you'd like to contribute code, ideas, or lemon-themed assets, please open an issue or fork the project.

## Try it without building

Every release on the [Releases page](https://github.com/Lemonatix/lemOS/releases) has a ready ISO image for each architecture. You only need QEMU (`sudo apt install qemu-system-x86`, on macOS `brew install qemu`).

```bash
# x86_64: opens a window, serial output in your terminal
qemu-system-x86_64 -M q35 -m 256M -smp 4 -cdrom lemos-x86_64.iso -serial stdio
```

The RISC-V and ARM images start through UEFI firmware, and the shell runs in your terminal:

```bash
# riscv64 (sudo apt install qemu-system-misc qemu-efi-riscv64)
truncate -s 32M riscv64-vars.fd
qemu-system-riscv64 -M virt,acpi=off -m 256M -nographic \
  -drive if=pflash,unit=0,format=raw,readonly=on,file=/usr/share/qemu-efi-riscv64/RISCV_VIRT_CODE.fd \
  -drive if=pflash,unit=1,format=raw,file=riscv64-vars.fd \
  -drive if=none,id=boot,format=raw,file=lemos-riscv64.iso -device virtio-blk-device,drive=boot

# aarch64 (sudo apt install qemu-system-arm qemu-efi-aarch64)
truncate -s 64M aarch64-vars.fd
qemu-system-aarch64 -M virt,acpi=off -cpu cortex-a72 -m 256M -nographic -nic none \
  -drive if=pflash,unit=0,format=raw,readonly=on,file=/usr/share/AAVMF/AAVMF_CODE.no-secboot.fd \
  -drive if=pflash,unit=1,format=raw,file=aarch64-vars.fd \
  -drive if=none,id=boot,format=raw,file=lemos-aarch64.iso -device virtio-blk-device,drive=boot
```

Type `help` at the `lemsh>` prompt. Good first commands: `version`, `sysinfo`, `ps`, `q bell`, `qpu demo ghz` and `qpu run`. With `-nographic`, press Ctrl+A then X to quit QEMU.

## Building and running

lemOS is written in Rust and boots with the [Limine](https://github.com/limine-bootloader/limine) bootloader. You can try it in the QEMU emulator without touching your real computer.

### What you need

- [Rust](https://rustup.rs) via `rustup`. The right nightly toolchain installs itself the first time you build, because of `kernel/rust-toolchain.toml`.
- QEMU, xorriso, git, make and a C compiler:
  - Ubuntu/Debian: `sudo apt install qemu-system-x86 xorriso git make gcc`
  - for RISC-V also: `sudo apt install qemu-system-misc qemu-efi-riscv64`
  - for ARM also: `sudo apt install qemu-system-arm qemu-efi-aarch64`
  - macOS (Homebrew): `brew install qemu xorriso`
  - Windows: use [WSL](https://learn.microsoft.com/windows/wsl/install) with Ubuntu and follow the Ubuntu line.

### Commands

Run these from the `lemOS/` folder:

```bash
make          # build the kernel and the bootable image build/lemos-x86_64.iso
make run      # start lemOS in QEMU (window plus serial output in your terminal)
make run-nox  # start lemOS without a window, serial output only
make test     # boot without a window, check boot, the shell, the quantum simulator, the QPU, multitasking and reboot
make clean    # remove all build output
```

The first build downloads Limine into `build/limine`.

lemOS runs on more than PCs. Put `ARCH=riscv64` or `ARCH=aarch64` in front to build and boot the RISC-V or ARM version, for example `make ARCH=aarch64 run-nox`. On RISC-V and ARM the shell runs on the serial console in your terminal.

### Project layout

```plaintext
kernel/
├── src/main.rs       # entry point (kmain), Limine requests, kprintln!, panic handler
├── src/arch/         # everything CPU-specific; the rest of the kernel is portable
│   ├── mod.rs        # the contract every architecture fulfils
│   ├── x86/          # x86_64: GDT/TSS, IDT, ACPI, APIC, paging, context switch, serial, PS/2
│   ├── riscv64/      # riscv64: traps, SBI firmware calls (console, timer), Sv39/48 paging, context switch
│   └── aarch64/      # aarch64: exception vectors, GICv2, generic timer, PL011 UART, 4-level paging, context switch
├── src/frames.rs     # physical memory: buddy allocator
├── src/allocator.rs  # kernel heap (Box, Vec, String)
├── src/task.rs       # tasks and the preemptive scheduler
├── src/time.rs       # timer ticks and uptime
├── src/input.rs      # keyboard buffer, wakes tasks waiting for keys
├── src/console.rs    # text output on the framebuffer
├── src/shell.rs      # lemsh, the shell: help, history, mem, ps, q, qpu, reboot, ...
├── src/quantum.rs    # quantum simulator (state vector, up to 16 qubits)
├── src/qpu/          # virtual QPU: circuits, chip topology, compiler, noise, jobs
├── src/logo.rs       # the lemon slice shown at boot
├── linker-<arch>.ld  # places the kernel in the higher half, one per architecture
├── x86_64-lemos.json # x86_64 target with SSE2 floating point
└── rust-toolchain.toml
boot/limine.conf     # bootloader menu
Makefile             # build, ISO, QEMU
scripts/boot-test.sh # headless boot test used by make test and CI
```

## Known limitations

lemOS is a hobby project in alpha. It is not meant for real work yet (unless you're very brave). Version 0.1 has:

- no user mode yet: the shell and all services run inside the kernel
- no disk, file system or network
- one CPU core on riscv64 and aarch64, and only the serial console there (x86_64 uses all cores and the screen)
- a German keyboard layout on x86_64
- a simulated QPU only; real quantum hardware is planned behind the same driver interface

See [CHANGELOG.md](CHANGELOG.md) for what changed in each version and the [Roadmap](#roadmap) for what comes next.
