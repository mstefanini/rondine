fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=proto/daemon.proto");
    // The server half is only used by examples/mock_daemon.rs.
    tonic_prost_build::configure()
        .build_client(true)
        .build_server(true)
        .compile_fds(protox::compile(["proto/daemon.proto"], ["proto"])?)?;
    Ok(())
}
