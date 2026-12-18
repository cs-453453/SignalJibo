// SPDX-License-Identifier: AGPL-3.0-only
fn main() {
    let sources = ["DeviceMessages.proto", "DeviceName.proto", "SignalService.proto", "Groups.proto"];
    for source in sources { println!("cargo:rerun-if-changed={source}"); }
    prost_build::compile_protos(&sources, &["."]).expect("compile Signal Desktop provisioning schema");
}
