//! Build script for ecsdb-proto crate.
//!
//! Compiles Protocol Buffer definitions into Rust code using tonic-build.
//! If protoc is not available, uses pre-generated stub code.

use std::io::Result;
use std::path::Path;
use std::process::Command;

fn main() -> Result<()> {
    let proto_files = [
        "proto/ecsdb/v1/common.proto",
        "proto/ecsdb/v1/entity.proto",
        "proto/ecsdb/v1/query.proto",
        "proto/ecsdb/v1/service.proto",
    ];

    // Rerun if any proto file changes
    for proto in &proto_files {
        println!("cargo:rerun-if-changed={}", proto);
    }

    // Check if protoc is available
    let protoc_available = Command::new("protoc")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);

    if !protoc_available {
        println!("cargo:warning=protoc not found, using pre-generated stub code");
        println!("cargo:warning=Install protoc to regenerate proto definitions");
        return Ok(());
    }

    let include_dirs = ["proto"];

    // Ensure output directory exists
    let out_dir = Path::new("src/generated");
    std::fs::create_dir_all(out_dir)?;

    // Compile protos with tonic
    tonic_build::configure()
        .build_server(true)
        .build_client(true)
        .out_dir(out_dir)
        .compile(&proto_files, &include_dirs)?;

    Ok(())
}
