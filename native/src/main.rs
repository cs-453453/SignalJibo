// SPDX-License-Identifier: AGPL-3.0-only
//! Native compatibility check for the same provisioning cipher Signal Desktop uses.
mod provisioning;
mod network;
mod registration;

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
    if argument.as_deref() == Some("--probe-network") {
        let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(runtime) => runtime,
            Err(_) => return std::process::ExitCode::FAILURE,
        };
        return match runtime.block_on(network::probe()) {
            Ok(()) => { println!("{{\"event\":\"network\",\"connected\":true}}"); std::process::ExitCode::SUCCESS }
            Err(error) => { eprintln!("{error}"); std::process::ExitCode::FAILURE }
        };
    }
    if argument.as_deref() != Some("--self-test") {
        eprintln!("Use --self-test or --probe-network");
        return std::process::ExitCode::FAILURE;
    }
    if check_provisioning().is_err() || provisioning::check_port().is_err() || registration::check_registration().is_err() {
        eprintln!("Native provisioning compatibility check failed");
        return std::process::ExitCode::FAILURE;
    }
    println!("{{\"event\":\"compatibility\",\"provisioning_cipher\":true,\"registration_preparation\":true,\"messaging\":false}}");
    std::process::ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    #[test]
    fn provisioning_cipher_round_trip() {
        super::check_provisioning().unwrap();
    }
}
