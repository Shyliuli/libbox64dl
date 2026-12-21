use abi_plan::{ABI, CFunc, CallPlan, abi_plan_gen};
use anyhow::{Result, bail, ensure};

pub(crate) fn gen_plans(cfunc: CFunc) -> Result<(CallPlan, CallPlan)> {
    let mut host = unsafe { std::mem::zeroed() };
    let status = abi_plan_gen(ABI::LoongArch64Lp64d, cfunc, &mut host);
    if status != 0 {
        bail!("host abi_plan_gen failed with status {status}");
    }

    let mut guest = unsafe { std::mem::zeroed() };
    let status = abi_plan_gen(ABI::X86_64Sysv, cfunc, &mut guest);
    if status != 0 {
        bail!("guest abi_plan_gen failed with status {status}");
    }

    ensure!(
        host.args_len == guest.args_len,
        "host/guest argument count mismatch"
    );
    Ok((host, guest))
}
