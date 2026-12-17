// SPDX-License-Identifier: AGPL-3.0-only
fn main() {
    let source = "DeviceMessages.proto";
    println!("cargo:rerun-if-changed={source}");
    prost_build::compile_protos(&[source], &["."]).expect("compile Signal Desktop provisioning schema");
}
