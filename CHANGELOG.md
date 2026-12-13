# Changelog

All notable changes to lemOS are listed here. lemOS uses [Semantic Versioning](https://semver.org): until 1.0, a new minor version (0.2, 0.3, …) finishes one phase of the [roadmap](docs/architecture.md), and anything may still change between them.

## [Unreleased]

## [0.2.0] – Fundament (not released yet)

Finishes phase 0.2 of the roadmap and makes the QPU a resource the kernel manages.

### Kernel
- Buddy allocator for physical memory (like Linux): contiguous, aligned blocks of 4 KiB to 4 MiB that merge back when freed; it needs no heap. `mem` shows the free blocks per size, `mem test` checks the allocator.

### Quantum
- Qubits are a resource the kernel manages: the chip is split into regions, and several jobs run side by side on one QPU, each in its own task, with a free qubit between regions against crosstalk (`qpu regions`).
- Every qubit and coupler has its own error rates that drift over time, with occasional sudden defects (`qpu calib`, `qpu calib drift S`).
- Noise-aware placement: jobs go to the best free qubits; `qpu compile` and the job result show the qubits and the estimated success.
- Calibration service `qcald` recalibrates drifted or old qubits in the background, never qubits that a job is using (`qpu calib now` does it at once).
- `qpu submit SHOTS COPIES` queues several copies of a circuit at once.
- Dynamic circuits: `measure Q BIT`, `reset Q`, `if BIT x|z Q`, `delay Q NS` and `decode`, on both QPU devices.
- Real-time feedback: decisions after a measurement run in the kernel; `qpu feedback kernel|user|cloud` sets how long the qubits wait, and `qpu teleport` shows the difference (about 93 % vs. 50 %).
- Error correction as a kernel service: a logical qubit in the distance-3 repetition code with a decoder that uses the syndrome history; `qpu qec` compares it with a physical qubit.

## [0.1.0] – Alpha

The first version of lemOS: a Rust kernel that boots on three CPU families, a small shell, and a quantum computing stack with a virtual QPU.

### Boot and hardware
- Boots with the Limine bootloader from an ISO image (BIOS and UEFI) in QEMU on **x86_64**, **riscv64** and **aarch64**.
- Architecture layer `kernel/src/arch/`: everything CPU-specific lives there, the rest of the kernel is portable.
- x86_64: GDT/TSS, IDT, ACPI (MADT), Local APIC timer and I/O APIC (8259 PIC as fallback), all CPUs started (SMP), PS/2 keyboard (German layout), COM1 serial, framebuffer console with colors and scrolling, SSE2 floating point.
- riscv64: traps, SBI console and timer, Sv39/Sv48 paging, one hart.
- aarch64: exception vectors, GICv2, generic timer, PL011 UART, 4-level paging, PSCI reset, one core.
- Panics are shown on the screen and the serial console.

### Kernel
- Physical memory: bitmap frame allocator that can free frames.
- 4 MiB kernel heap (`Box`, `Vec`, `String`).
- Preemptive round-robin scheduler for kernel tasks on all CPUs, with guard pages under every task stack and one idle task per CPU.
- Uptime clock, sleeping tasks, wait/wake on events.

### Shell (lemsh)
- `help`, `clear`, `echo`, `reboot`, `version`, `sysinfo`, `mem`, `ps`, `uptime`, `sleep`.
- `history` and arrow keys up/down to bring back earlier commands.

### Quantum
- `q`: state-vector simulator with up to 16 qubits (H, X, Y, Z, S, T, RX/RY/RZ, CX, CZ, SWAP, measurement).
- `qpu`: virtual QPU device with a 4x4 qubit grid, native gates RZ/SX/X/CZ, a compiler with SWAP routing, gate decomposition and optimization, a noise model and a job queue served by the kernel task `qpud`.
- Noisy jobs spread their shots over all CPUs.
- Driver interface `QpuBackend`: `qpu devices` lists qpu0 (chip simulator with noise) and qpu1 (ideal simulator), `qpu use N` switches between them.

### Project
- `make`, `make run`, `make run-nox`, `make test`; `ARCH=riscv64` or `ARCH=aarch64` builds the other ports.
- CI builds all three architectures and runs a full boot test in QEMU for each.
- Code under GPL-3.0, documentation and assets under CC BY 4.0.

[Unreleased]: https://github.com/Lemonatix/lemOS/compare/v0.1.0...HEAD
[0.2.0]: https://github.com/Lemonatix/lemOS/releases/tag/v0.2.0
[0.1.0]: https://github.com/Lemonatix/lemOS/releases/tag/v0.1.0
