# lemOS kernel architecture

lemOS has two goals that shape the kernel:

1. Run on ordinary computers: **x86_64** today, **ARM (aarch64)** and **RISC-V (riscv64)** boot too (one core each so far).
2. Be the operating system for **quantum computers**, where the QPU is a co-processor that the kernel manages.

This page explains how the kernel is split so both goals stay reachable. It is licensed under CC BY 4.0 like all docs.

## Layers

```plaintext
┌──────────────────────────────────────────────────────────────┐
│ lemsh (shell)            q, qpu, mem, ps, sysinfo, ...        │
├──────────────────────────────────────────────────────────────┤
│ Portable kernel core                                          │
│  task.rs     scheduler, tasks, blocking and waking            │
│  frames.rs   physical memory (bitmap frame allocator)         │
│  allocator   kernel heap                                      │
│  time.rs     ticks, uptime          input.rs  key buffer      │
│  quantum.rs  state-vector simulator                           │
│  qpu/        QPU device: compiler, noise, job queue, qpud     │
├──────────────────────────────────────────────────────────────┤
│ arch/  (one folder per CPU family, chosen at compile time)    │
│  x86/  GDT/TSS, IDT, ACPI, Local APIC + I/O APIC, paging,     │
│        context switch, COM1 serial, PS/2 keyboard             │
│  riscv64/  traps, SBI console and timer, Sv39/Sv48 paging,    │
│            context switch                                     │
│  aarch64/  exception vectors, GICv2, generic timer, PL011,    │
│            4-level paging, context switch                     │
└──────────────────────────────────────────────────────────────┘
```

The rule is the same as in Linux: only `arch/` may contain assembly, CPU registers, page table formats or interrupt controllers. Everything else talks to the hardware through the functions listed in `kernel/src/arch/mod.rs`.

## What a new architecture has to provide

| Area | x86_64 (done) | aarch64 (boots, 1 core) | riscv64 (boots, 1 hart) |
|------|---------------|-------------------|-------------------|
| Boot | Limine | Limine (UEFI) | Limine (UEFI) |
| Hardware description | ACPI (MADT) | Device Tree (QEMU `acpi=off`) | Device Tree |
| Interrupt controller | Local APIC + I/O APIC | GICv2 | timer via SBI; PLIC / AIA planned |
| Timer | Local APIC timer, calibrated with the PIT | Generic Timer (virtual timer, PPI 27) | SBI timer (`stimecmp`) |
| Page tables | 4-level, `x86_64` crate | 4-level, 4 KiB granule | Sv39 / Sv48 |
| Context switch | save rbx, rbp, r12–r15; interrupt handlers save xmm0–15 | save x19–x30, sp, d8–d15; exceptions save q0–q31 | save s0–s11, ra, sp, F/V state |
| Serial console | COM1 (16550) | PL011 UART | SBI debug console |
| Keyboard | PS/2 | serial console, polled every tick | serial console, polled every tick |

Limine supports all three CPU families, so the boot path and the Limine requests in `main.rs` stay the same. QEMU can emulate all three (`qemu-system-aarch64 -M virt`, `qemu-system-riscv64 -M virt`), so CI can test every port. CI builds and boots all three (`make ARCH=riscv64 test`, `make ARCH=aarch64 test`); on RISC-V and ARM, Limine runs as a UEFI program on the edk2 firmware, and QEMU runs with `acpi=off` so Limine reads the hardware from the device tree.

## The QPU is a device, not an architecture

A quantum processor does not run an operating system itself. It is driven by a classical computer: a program builds a circuit, the system compiles it for the chip, runs it many times (shots) and returns measurement statistics. That is why lemOS treats the QPU like Linux treats a GPU:

- `qpu/backend.rs` defines the driver interface `QpuBackend` (properties, run a circuit). Every device is `qpuN` behind it: today `qpu0` is a simulated 4×4 chip with compiler and noise, `qpu1` an exact simulator without topology or noise. A driver for real hardware only implements the trait and registers itself. The split follows QDMI (properties, job, result).
- Jobs name their device; `submit`, `process`, `result` and `wait` stay the same for every backend.
- `qpud` is the driver's kernel task. It sleeps until a job is submitted, then runs it in the background while the shell stays responsive. The scheduler shares the CPU between them.
- The compiler (routing, decomposition, optimization) and the noise model belong to the driver, because they depend on the chip.

## Qubits are a resource the kernel manages

Other systems send a circuit to a QPU and get the whole chip for it. lemOS manages qubits the way a kernel manages memory and CPUs:

- **Calibration** (`qpu/calibration.rs`): every qubit has its own gate, readout and T1 quality, every coupler its own CZ error. They start from the chip's fixed manufacturing quality and drift every second; now and then a material defect suddenly makes a qubit much worse, as on real chips.
- **Regions** (`qpu/regions.rs`): a running job owns a connected region of the chip. Between two regions there is always a free qubit, because neighbouring qubits disturb each other (crosstalk). So several small jobs run at the same time on one QPU, each in its own `qpu-job` task.
- **Noise-aware placement** (`qpu/placement.rs`): for a new job, regions grow from every free qubit along the best neighbours; the busiest logical qubit gets the best-connected physical one. Every candidate is compiled, and the one with the highest estimated success (product of 1 − error over all gates and readouts) wins. This is to a QPU what NUMA awareness is to a CPU scheduler.
- **`qcald`**, the calibration service, recalibrates qubits that drifted too far or are too old. It only takes free qubits, and while it measures them no job can use them.
- A backend takes part through `QpuBackend::claim` and `release`. Devices without regions (like `qpu1`) accept every job at once.

## Real-time feedback belongs in the kernel

Dynamic circuits measure a qubit in the middle of a run and decide classically what comes next (`measure`, `reset`, `if BIT x|z Q`, `decode`). While the classical side decides, every qubit waits and loses coherence. With T1 around 25 µs, *where* the decision runs matters more than anything else (`qpu/realtime.rs`):

| Path | Wait | Teleportation arrives correctly |
|------|------|------|
| `kernel` (lemOS, next to the device) | 1 µs | about 93 % |
| `user` (program behind a system call) | 20 µs | about 61 % |
| `cloud` (today's remote QPUs) | 1 ms | about 50 %, i.e. random |

The simulator models the wait as amplitude damping and dephasing on every qubit in the job, once per measurement. `qpu feedback` switches the path, `qpu teleport` runs all three.

## Error correction is a kernel service

`qpu/qec.rs` turns five physical qubits into one logical qubit with the distance-3 repetition code: three data qubits, two helpers that measure the parity of their neighbours every round. The decoder runs in the kernel inside the job and answers within the feedback window. It keeps the syndrome of the last round and only corrects when two rounds agree, so a single readout error of a helper does not cause a wrong correction; the final read-out is a majority vote. `qpu qec` compares the logical qubit with the best physical qubit kept in `|1>` for the same time: with the default noise about 11 % vs. 30 % errors after 10 rounds.

The repetition code only catches bit flips. Phase errors need the surface code, which needs at least 17 qubits per logical qubit, more than the state-vector simulator handles today.

So "lemOS for QPUs" means: lemOS runs on x86_64, ARM or RISC-V and manages one or more QPUs as devices.

## Scheduler rules

All CPUs run tasks. Every CPU has its own Local APIC timer and its own idle task, and they share one task table. A noisy QPU job splits its shots into one worker task per CPU (4 CPUs: about 3.9 times faster). To avoid hangs:

- The task table is only locked with interrupts disabled.
- A task whose registers are still being saved by a context switch is marked and cannot start on another CPU until the switch is done.
- No heap memory is allocated or freed with interrupts disabled, so there is a fixed number of task slots.
- A task that waits for something (a key, a QPU job, a timeout) is blocked and gets no CPU time. The condition is checked with interrupts disabled, so no wake-up is lost.
- Every task stack has an unmapped guard page below it. A stack overflow causes a page fault with a clear "stack overflow in task …" message.

## Next steps

1. Scale better on many CPUs: today all CPUs share one task table and lock. Next are per-CPU run queues with work stealing, and inter-processor interrupts so an idle CPU wakes at once instead of at its next timer tick.
2. User mode: separate address spaces, system calls (`syscall`/`sysret`), loading programs.
3. Even faster quantum simulation: SSE2 is on (own target `kernel/x86_64-lemos.json`, about 8 times faster than soft-float). AVX would need XSAVE and a check of the CPU's features at boot.
4. Ports: more cores on riscv64 and aarch64 (SBI HSM, PSCI CPU_ON), device interrupts (PLIC, GIC SPIs), virtio-input and a graphics console there, and reading the timer frequency from the device tree.
