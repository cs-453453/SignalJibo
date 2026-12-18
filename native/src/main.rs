// SPDX-License-Identifier: AGPL-3.0-only
//! Native compatibility check for the same provisioning cipher Signal Desktop uses.
mod provisioning;
mod network;
mod registration;
mod account_state;
mod messages;
mod protocol_store;
mod chat;
mod attachments;
mod groups;

use libsignal_provisioning::{RecvProvisionCiphertextState, encrypt_provision_message};

fn check_provisioning() -> Result<(), Box<dyn std::error::Error>> {
    let mut rng = rand::rng();
    let receiver = RecvProvisionCiphertextState::generate(&mut rng);
    let message = b"SignalJibo provisioning compatibility test";
    let ciphertext = encrypt_provision_message(&mut rng, &receiver.public_key(), message)?;
    let decrypted = receiver.decrypt_envelope(&ciphertext)?;
    if decrypted != message {
        return Err("provisioning round trip did not match".into());
    }
    let wrong_receiver = RecvProvisionCiphertextState::generate(&mut rng);
    if wrong_receiver.decrypt_envelope(&ciphertext).is_ok() {
        return Err("unrelated provisioning key accepted the envelope".into());
    }
    let mut corrupted = ciphertext;
    if let Some(last) = corrupted.last_mut() {
        *last ^= 1;
    }
    if receiver.decrypt_envelope(&corrupted).is_ok() {
        return Err("modified provisioning envelope was accepted".into());
    }
    Ok(())
}

fn main() -> std::process::ExitCode {
    let argument = std::env::args().nth(1);
    if argument.as_deref() == Some("--chat-demo") { return run_network(chat::demo(), "closed"); }
    if matches!(argument.as_deref(), Some("--probe-network" | "--link" | "--state" | "--chat")) {
        if argument.as_deref() == Some("--probe-network") {
            return run_network(network::probe(), "network");
        }
        let Some(directory) = std::env::args_os().nth(2) else {
            eprintln!("Account data directory required");
            return std::process::ExitCode::FAILURE;
        };
        let store = match account_state::AccountState::open(std::path::Path::new(&directory)) {
            Ok(store) => store,
            Err(error) => { eprintln!("{error}"); return std::process::ExitCode::FAILURE; }
        };
        if argument.as_deref() == Some("--state") {
            println!("{}", serde_json::json!({"event":"state","state":store.status()}));
            return std::process::ExitCode::SUCCESS;
        }
        if argument.as_deref() == Some("--chat") { return run_network(chat::run(&store), "closed"); }
        return run_network(network::link(&store, |event| println!("{event}")), "linked");
    }
    if argument.as_deref() != Some("--self-test") {
        eprintln!("Use --self-test or --probe-network");
        return std::process::ExitCode::FAILURE;
    }
    if check_provisioning().is_err() || provisioning::check_port().is_err() || registration::check_registration().is_err() {
        eprintln!("Native provisioning compatibility check failed");
        return std::process::ExitCode::FAILURE;
    }
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("local crypto runtime");
    if runtime.block_on(messages::check_text()).is_err() { eprintln!("Native text encryption test failed"); return std::process::ExitCode::FAILURE; }
    println!("{{\"event\":\"compatibility\",\"provisioning_cipher\":true,\"registration_preparation\":true,\"text_encryption\":true,\"messaging\":false}}");
    std::process::ExitCode::SUCCESS
}

fn run_network(future: impl std::future::Future<Output = Result<(), &'static str>>, event: &str) -> std::process::ExitCode {
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(_) => return std::process::ExitCode::FAILURE,
    };
    match runtime.block_on(future) {
        Ok(()) => { println!("{}", serde_json::json!({"event":event,"connected":true})); std::process::ExitCode::SUCCESS }
        Err(error) => { eprintln!("{error}"); std::process::ExitCode::FAILURE }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn provisioning_cipher_round_trip() {
        super::check_provisioning().unwrap();
    }
}
