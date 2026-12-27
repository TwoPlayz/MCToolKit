use mctk_par::memory;

#[global_allocator]
static MEMORY: memory::Memory = memory::Memory;

fn main() -> std::process::ExitCode {
    memory::tend();
    mctk_cli::main_from(std::env::args_os())
}
