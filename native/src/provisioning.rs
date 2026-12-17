// Copyright 2020-2026 Signal Messenger, LLC
// SPDX-License-Identifier: AGPL-3.0-only
//! Native port of Signal Desktop's ProvisioningCipher and linkDeviceRoute.
//! Account registration is a separate step and must succeed before any linked
//! state is persisted. This module performs no network I/O or credential logging.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use libsignal_core::curve::PrivateKey;
use libsignal_provisioning::RecvProvisionCiphertextState;
use prost::Message;
use uuid::Uuid;

pub(crate) mod proto {
    include!(concat!(env!("OUT_DIR"), "/signalservice.rs"));
}

pub struct ProvisioningSession {
    cipher: RecvProvisionCiphertextState,
}

impl ProvisioningSession {
    pub fn new() -> Self {
        Self { cipher: RecvProvisionCiphertextState::generate(&mut rand::rng()) }
    }

    /// Address is supplied by Signal's provisioning WebSocket. Keep it opaque.
    /// History transfer is deliberately omitted until the backup port is ready.
    pub fn link_url(&self, address: &str) -> Result<String, &'static str> {
        if address.is_empty() || address.len() > 1024 {
            return Err("invalid provisioning address");
        }
        let public_key = STANDARD.encode(self.cipher.public_key());
        let parameters = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("uuid", address)
            .append_pair("pub_key", &public_key)
            .append_pair("capabilities", "nopni,nopni2")
            .finish();
        Ok(format!("sgnl://linkdevice?{parameters}"))
    }

    /// Authenticate and decode an envelope using upstream libsignal and the
    /// exact DeviceMessages.proto from the current Signal Desktop release.
    /// The session is consumed so a single key cannot accept multiple envelopes.
    pub fn decrypt(self, envelope: &[u8]) -> Result<proto::ProvisionMessage, &'static str> {
        let plaintext = zeroize::Zeroizing::new(self.cipher.decrypt_envelope(envelope)
            .map_err(|_| "invalid provisioning envelope")?);
        let message = proto::ProvisionMessage::decode(plaintext.as_slice())
            .map_err(|_| "invalid provisioning message")?;
        validate(&message)?;
        Ok(message)
    }
}

pub(crate) fn service_id(binary: Option<&[u8]>, text: Option<&str>) -> Result<Option<Uuid>, &'static str> {
    if let Some(binary) = binary.filter(|value| !value.is_empty()) {
        return Uuid::from_slice(binary).map(Some).map_err(|_| "invalid service ID");
    }
    text.map(|value| Uuid::parse_str(value).map_err(|_| "invalid service ID")).transpose()
}

pub(crate) fn validate(message: &proto::ProvisionMessage) -> Result<(), &'static str> {
    let aci = service_id(message.aci_binary.as_deref(), message.aci.as_deref())?;
    if aci.is_none() { return Err("missing ACI"); }
    let aci_key = message.aci_identity_key_private.as_deref().ok_or("missing ACI key")?;
    PrivateKey::deserialize(aci_key).map_err(|_| "invalid ACI key")?;
    if message.profile_key.as_ref().is_none_or(|value| value.len() != 32) {
        return Err("missing or invalid profile key");
    }
    if message.provisioning_code.as_ref().is_none_or(|value| value.is_empty()) {
        return Err("missing provisioning code");
    }
    if message.master_key.as_ref().is_none_or(|value| value.len() != 32)
        && message.account_entropy_pool.as_ref().is_none_or(|value| value.is_empty()) {
        return Err("missing account recovery key");
    }
    let pni = service_id(message.pni_binary.as_deref(), message.pni.as_deref())?;
    let pni_key = message.pni_identity_key_private.as_deref().filter(|value| !value.is_empty());
    match (pni, pni_key) {
        (Some(_), Some(key)) => {
            PrivateKey::deserialize(key).map_err(|_| "invalid PNI key")?;
            if message.number.as_ref().is_none_or(|value| value.is_empty()) {
                return Err("missing phone number");
            }
        }
        (None, None) => {
            if message.auth_credential_salt.as_ref().is_none_or(|value| value.len() != 16) {
                return Err("missing authentication salt");
            }
        }
        _ => return Err("PNI and PNI key must be supplied together"),
    }
    Ok(())
}

pub fn check_port() -> Result<(), &'static str> {
    let session = ProvisioningSession::new();
    let link = session.link_url("test+/=address")?;
    let parsed = url::Url::parse(&link).map_err(|_| "invalid link URL")?;
    let arguments: std::collections::HashMap<_, _> = parsed.query_pairs().collect();
    if parsed.scheme() != "sgnl" || parsed.host_str() != Some("linkdevice")
        || arguments.get("uuid").map(|value| value.as_ref()) != Some("test+/=address")
        || arguments.get("capabilities").map(|value| value.as_ref()) != Some("nopni,nopni2") {
        return Err("link URL does not match upstream route");
    }
    let key = arguments.get("pub_key").ok_or("missing public key")?;
    let decoded = STANDARD.decode(key.as_bytes()).map_err(|_| "invalid public key encoding")?;
    let public_key: [u8; 33] = decoded.try_into().map_err(|_| "invalid public key length")?;
    let mut rng = rand::rng();
    let identity = libsignal_core::curve::KeyPair::generate(&mut rng);
    let message = proto::ProvisionMessage {
        aci_identity_key_private: Some(identity.private_key.serialize().to_vec()),
        aci_binary: Some(vec![1; 16]),
        profile_key: Some(vec![2; 32]),
        master_key: Some(vec![3; 32]),
        auth_credential_salt: Some(vec![4; 16]),
        provisioning_code: Some("test-code".into()),
        ..Default::default()
    };
    let envelope = libsignal_provisioning::encrypt_provision_message(&mut rng, &public_key, &message.encode_to_vec())
        .map_err(|_| "could not create test envelope")?;
    let result = session.decrypt(&envelope)?;
    if result.provisioning_code != message.provisioning_code {
        return Err("provisioning round trip did not match");
    }
    let mut missing_identity = message;
    missing_identity.aci_identity_key_private = None;
    if validate(&missing_identity).is_ok() {
        return Err("incomplete provisioning message was accepted");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn desktop_provisioning_route_and_envelope() { super::check_port().unwrap(); }
}
