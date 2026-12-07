fn main() {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    if args.len() != 2 {
        std::process::exit(2);
    }
    match std::fs::rename(&args[0], &args[1]) {
        Ok(()) => println!("{{\"ok\":true,\"os_error\":null}}"),
        Err(error) => println!(
            "{{\"ok\":false,\"os_error\":{}}}",
            error
                .raw_os_error()
                .map_or_else(|| "null".into(), |code| code.to_string())
        ),
    }
}
