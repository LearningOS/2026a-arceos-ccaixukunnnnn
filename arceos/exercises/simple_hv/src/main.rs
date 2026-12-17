#![cfg_attr(feature = "axstd", no_std)]
#![cfg_attr(feature = "axstd", no_main)]
#![feature(asm_const)]
#![feature(riscv_ext_intrinsics)]

#[cfg(feature = "axstd")]
extern crate axstd as std;
extern crate alloc;
#[macro_use]
extern crate axlog;

mod task;
mod vcpu;
mod regs;
mod csrs;
mod sbi;
mod loader;

use vcpu::VmCpuRegisters;
use riscv::register::{scause, sstatus, stval};
use csrs::defs::hstatus;
use tock_registers::LocalRegisterCopy;
use csrs::{RiscvCsrTrait, CSR};
use vcpu::_run_guest;
use sbi::SbiMessage;
use loader::load_vm_image;
use axhal::mem::{MemoryAddr, PAGE_SIZE_4K, PhysAddr, VirtAddr};
use axhal::paging::MappingFlags;
use axmm::AddrSpace;
use crate::regs::GprIndex::{A0, A1};

const VM_ENTRY: usize = 0x8020_0000;

#[cfg_attr(feature = "axstd", no_mangle)]
fn main() {
    ax_println!("Hypervisor ...");

    // A new address space for vm.
    let mut uspace = axmm::new_user_aspace().unwrap();

    // Load vm binary file into address space.
    if let Err(e) = load_vm_image("/sbin/skernel2", &mut uspace) {
        panic!("Cannot load app! {:?}", e);
    }

    // Setup context to prepare to enter guest mode.
    let mut ctx = VmCpuRegisters::default();
    prepare_guest_context(&mut ctx);

    // Setup pagetable for 2nd address mapping.
    let ept_root = uspace.page_table_root();
    prepare_vm_pgtable(ept_root);

    // Kick off vm and wait for it to exit.
    while !run_guest(&mut ctx, &mut uspace) {
    }

    panic!("Hypervisor ok!");
}

fn prepare_vm_pgtable(ept_root: PhysAddr) {
    let hgatp = 8usize << 60 | usize::from(ept_root) >> 12;
    unsafe {
        core::arch::asm!(
            "csrw hgatp, {hgatp}",
            hgatp = in(reg) hgatp,
        );
        core::arch::riscv64::hfence_gvma_all();
    }
}

fn run_guest(ctx: &mut VmCpuRegisters, uspace: &mut AddrSpace) -> bool {
    let flags = axhal::arch::local_irq_save_and_disable();
    unsafe {
        _run_guest(ctx);
    }
    let done = vmexit_handler(ctx, uspace);
    axhal::arch::local_irq_restore(flags);
    done
}

#[allow(unreachable_code)]
fn vmexit_handler(ctx: &mut VmCpuRegisters, uspace: &mut AddrSpace) -> bool {
    use scause::{Exception, Trap};

    let scause = scause::read();
    match scause.cause() {
        Trap::Exception(Exception::VirtualSupervisorEnvCall) => {
            let sbi_msg = SbiMessage::from_regs(ctx.guest_regs.gprs.a_regs()).ok();
            ax_println!("VmExit Reason: VSuperEcall: {:?}", sbi_msg);
            if let Some(msg) = sbi_msg {
                match msg {
                    SbiMessage::Reset(_) => {
                        let a0 = ctx.guest_regs.gprs.reg(A0);
                        let a1 = ctx.guest_regs.gprs.reg(A1);
                        ax_println!("a0 = {:#x}, a1 = {:#x}", a0, a1);
                        assert_eq!(a0, 0x6688);
                        assert_eq!(a1, 0x1234);
                        ax_println!("Shutdown vm normally!");
                        return true;
                    },
                    _ => todo!(),
                }
            } else {
                panic!("bad sbi message! ");
            }
        },
        Trap::Exception(Exception::IllegalInstruction) => {
            let inst = stval::read();
            let opcode = inst & 0x7f;
            let funct3 = (inst >> 12) & 0x7;
            let csr = (inst >> 20) & 0xfff;
            // Handle `csrr rd, mhartid` (CSR 0xf14, CSRRS with funct3 = 0b010)
            if opcode == 0x73 && funct3 == 0x2 && csr == 0xf14 {
                let rd = ((inst >> 7) & 0x1f) as u32;
                let rd_idx = crate::regs::GprIndex::from_raw(rd).expect("invalid rd register");
                ctx.guest_regs.gprs.set_reg(rd_idx, 0x1234);
                ctx.guest_regs.sepc += if (inst & 0b11) == 0b11 { 4 } else { 2 };
            } else {
                panic!(
                    "Bad instruction: {:#x} sepc: {:#x}",
                    inst,
                    ctx.guest_regs.sepc
                );
            }
        },
        Trap::Exception(Exception::LoadGuestPageFault) => {
            let stval = stval::read();
            let htval: usize;
            unsafe {
                core::arch::asm!("csrr {}, htval", out(reg) htval);
            }
            let gpa = if htval != 0 {
                (htval << 2) | (stval & 0x3)
            } else {
                stval
            };
            let page_va = VirtAddr::from(gpa).align_down_4k();
            uspace
                .map_alloc(
                    page_va,
                    PAGE_SIZE_4K,
                    MappingFlags::READ | MappingFlags::WRITE | MappingFlags::USER,
                    true,
                )
                .expect("failed to map guest page");
            if gpa == 64 {
                uspace
                    .write(VirtAddr::from(gpa), &0x6688usize.to_le_bytes())
                    .expect("failed to write guest mmio value");
            }
            unsafe {
                core::arch::riscv64::hfence_gvma_all();
            }
        },
        Trap::Interrupt(_) => {
            for handler in axhal::trap::IRQ {
                handler(scause.bits());
            }
        },
        _ => {
            panic!(
                "Unhandled trap: {:?}, sepc: {:#x}, stval: {:#x}",
                scause.cause(),
                ctx.guest_regs.sepc,
                stval::read()
            );
        }
    }
    false
}

fn prepare_guest_context(ctx: &mut VmCpuRegisters) {
    // Set hstatus
    let mut hstatus = LocalRegisterCopy::<usize, hstatus::Register>::new(
        riscv::register::hstatus::read().bits(),
    );
    // Set Guest bit in order to return to guest mode.
    hstatus.modify(hstatus::spv::Guest);
    // Set SPVP bit in order to accessing VS-mode memory from HS-mode.
    hstatus.modify(hstatus::spvp::Supervisor);
    CSR.hstatus.write_value(hstatus.get());
    ctx.guest_regs.hstatus = hstatus.get();

    // Set sstatus in guest mode with host interrupts masked during guest entry/exit swap.
    let mut sstatus = sstatus::read();
    sstatus.set_spp(sstatus::SPP::Supervisor);
    sstatus.set_sie(false);
    sstatus.set_spie(false);
    ctx.guest_regs.sstatus = sstatus.bits();
    // Return to entry to start vm.
    ctx.guest_regs.sepc = VM_ENTRY;
}
