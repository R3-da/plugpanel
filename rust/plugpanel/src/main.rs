fn main() {
    // Exit quietly when the reader goes away (`plugpanel catalog | head`), like
    // other Unix tools, instead of panicking on a broken pipe.
    plugpanel::sys::default_sigpipe();
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(plugpanel::cli::main(args));
}
