fn main() {
    if let Err(error) = portwyn_xpc::run_vmm_service() {
        eprintln!("Portwyn VMM XPC service could not start: {error}");
        std::process::exit(1);
    }
}
