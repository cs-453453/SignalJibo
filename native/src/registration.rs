// Copyright 2021-2026 Signal Messenger, LLC
// SPDX-License-Identifier: AGPL-3.0-only
//! Native preparation of the linked-device registration request from Signal Desktop's
//! AccountManager, Curve, Crypto and WebAPI. This never submits a registration request.
use std::time::{SystemTime, UNIX_EPOCH};
use base64::{Engine as _, engine::general_purpose::{STANDARD, STANDARD_NO_PAD}};
use ctr::cipher::{KeyIvInit, StreamCipher};
use hmac::{Hmac, KeyInit, Mac};
use libsignal_protocol::{GenericSignedPreKey, IdentityKeyPair, KeyPair, KyberPreKeyRecord, SignedPreKeyRecord, Timestamp, kem};
use prost::Message;
use rand::{Rng, RngCore};
use serde_json::{Value, json};
use sha2::Sha256;
use uuid::Uuid;
use crate::provisioning::{proto, service_id, validate};

type Aes256Ctr = ctr::Ctr128BE<aes::Aes256>;

fn hmac(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key size");
    mac.update(message);
    mac.finalize().into_bytes().into()
}

fn device_name(name: &str, identity: &IdentityKeyPair) -> Result<String, &'static str> {
    let ephemeral = KeyPair::generate(&mut rand::rng());
    let shared = ephemeral.private_key.calculate_agreement(identity.public_key()).map_err(|_| "device name agreement failed")?;
    let synthetic_iv = hmac(&hmac(&shared, b"auth"), name.as_bytes())[..16].to_vec();
    let cipher_key = hmac(&hmac(&shared, b"cipher"), &synthetic_iv);
    let mut ciphertext = name.as_bytes().to_vec();
    Aes256Ctr::new(&cipher_key.into(), &[0u8; 16].into()).apply_keystream(&mut ciphertext);
    let message = proto::DeviceName { ephemeral_public: Some(ephemeral.public_key.serialize().to_vec()),
        synthetic_iv: Some(synthetic_iv), ciphertext: Some(ciphertext) };
    Ok(STANDARD.encode(message.encode_to_vec()))
}

struct AccountKeys {
    identity: IdentityKeyPair,
    registration_id: u16,
    signed: SignedPreKeyRecord,
    kyber: KyberPreKeyRecord,
}

impl AccountKeys {
    fn prepare(private: &[u8]) -> Result<Self, &'static str> {
        let secret = libsignal_protocol::PrivateKey::deserialize(private).map_err(|_| "invalid identity key")?;
        let identity = IdentityKeyPair::try_from(secret).map_err(|_| "invalid identity key")?;
        let mut rng = rand::rng();
        let keys = KeyPair::generate(&mut rng);
        let signature = identity.private_key().calculate_signature(&keys.public_key.serialize(), &mut rng)
            .map_err(|_| "could not sign prekey")?;
        let milliseconds = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_| "invalid device time")?.as_millis();
        let timestamp = Timestamp::from_epoch_millis(u64::try_from(milliseconds).map_err(|_| "invalid device time")?);
        let signed = SignedPreKeyRecord::new(rng.random_range(1..=0xFFFFFF).into(), timestamp, &keys, &signature);
        let kyber = KyberPreKeyRecord::generate(kem::KeyType::Kyber1024, rng.random_range(1..=0xFFFFFF).into(), identity.private_key())
            .map_err(|_| "could not generate post-quantum prekey")?;
        Ok(Self { identity, registration_id: rng.random_range(1..16383), signed, kyber })
    }
    fn signed_upload(&self) -> Result<Value, &'static str> {
        Ok(json!({"keyId":u32::from(self.signed.id().map_err(|_| "invalid prekey ID")?),
            "publicKey":STANDARD.encode(self.signed.public_key().map_err(|_| "invalid prekey")?.serialize()),
            "signature":STANDARD.encode(self.signed.signature().map_err(|_| "invalid prekey signature")?)}))
    }
    fn kyber_upload(&self) -> Result<Value, &'static str> {
        Ok(json!({"keyId":u32::from(self.kyber.id().map_err(|_| "invalid Kyber ID")?),
            "publicKey":STANDARD.encode(self.kyber.public_key().map_err(|_| "invalid Kyber key")?.serialize()),
            "signature":STANDARD.encode(self.kyber.signature().map_err(|_| "invalid Kyber signature")?)}))
    }
}

/// Contains the private account and prekey material. Never log or send this
/// structure; only the public upload request is meant for Signal's TLS endpoint.
struct PreparedRegistration {
    aci: Uuid,
    pni: Option<Uuid>,
    password: String,
    aci_keys: AccountKeys,
    pni_keys: Option<AccountKeys>,
    provisioning: proto::ProvisionMessage,
}

impl PreparedRegistration {
    fn prepare(provisioning: proto::ProvisionMessage) -> Result<Self, &'static str> {
        validate(&provisioning)?;
        let aci = service_id(provisioning.aci_binary.as_deref(), provisioning.aci.as_deref())?.ok_or("missing ACI")?;
        let pni = service_id(provisioning.pni_binary.as_deref(), provisioning.pni.as_deref())?;
        let aci_keys = AccountKeys::prepare(provisioning.aci_identity_key_private.as_deref().ok_or("missing identity key")?)?;
        let pni_keys = provisioning.pni_identity_key_private.as_deref().filter(|value| !value.is_empty()).map(AccountKeys::prepare).transpose()?;
        let mut password = [0u8; 16]; rand::rng().fill_bytes(&mut password);
        Ok(Self { aci, pni, password: STANDARD_NO_PAD.encode(password), aci_keys, pni_keys, provisioning })
    }

    fn upload_request(&self) -> Result<Value, &'static str> {
        // Preserve the exact upstream field shape. Additional application-level
        // capabilities are false until their corresponding client behavior exists.
        let mut attributes = json!({"fetchesMessages": true, "name": device_name("Jibo", &self.aci_keys.identity)?,
            "registrationId": self.aci_keys.registration_id,
            "capabilities": { "attachmentBackfill": false, "replyPrivately": false,
                "spqr": true, "usernameChangeSyncMessage": false, "optionalPhoneNumber": self.pni.is_none(), "storage": false }});
        let mut request = json!({"verificationCode":self.provisioning.provisioning_code,
            "aciSignedPreKey":self.aci_keys.signed_upload()?, "aciPqLastResortPreKey":self.aci_keys.kyber_upload()?});
        if let Some(keys) = &self.pni_keys {
            attributes["pniRegistrationId"] = json!(keys.registration_id);
            request["pniSignedPreKey"] = keys.signed_upload()?;
            request["pniPqLastResortPreKey"] = keys.kyber_upload()?;
        }
        request["accountAttributes"] = attributes;
        Ok(request)
    }
}

pub fn check_registration() -> Result<(), &'static str> {
    let identity = IdentityKeyPair::generate(&mut rand::rng());
    let provision = proto::ProvisionMessage { aci_binary: Some(vec![1; 16]), aci_identity_key_private: Some(identity.private_key().serialize()),
        profile_key: Some(vec![2; 32]), master_key: Some(vec![3; 32]), auth_credential_salt: Some(vec![4; 16]),
        provisioning_code: Some("development-fixture".into()), ..Default::default() };
    let mut with_pni = provision.clone();
    with_pni.pni_binary = Some(vec![5; 16]);
    with_pni.pni_identity_key_private = Some(IdentityKeyPair::generate(&mut rand::rng()).private_key().serialize());
    with_pni.number = Some("+12025550100".into());
    let pni_prepared = PreparedRegistration::prepare(with_pni)?;
    let pni_request = pni_prepared.upload_request()?;
    if pni_request.get("pniSignedPreKey").is_none() || pni_request.get("pniPqLastResortPreKey").is_none() || pni_request["accountAttributes"]["pniRegistrationId"].is_null() {
        return Err("missing PNI registration fields");
    }
    let prepared = PreparedRegistration::prepare(provision)?;
    let request = prepared.upload_request()?;
    if prepared.aci != Uuid::from_bytes([1; 16]) || prepared.password.len() != 22 || request.get("pniSignedPreKey").is_some() {
        return Err("incorrect registration metadata");
    }
    for key in ["aciSignedPreKey", "aciPqLastResortPreKey"] {
        let upload = &request[key];
        let public = STANDARD.decode(upload["publicKey"].as_str().ok_or("missing public prekey")?).map_err(|_| "invalid prekey encoding")?;
        let signature = STANDARD.decode(upload["signature"].as_str().ok_or("missing prekey signature")?).map_err(|_| "invalid signature encoding")?;
        if !identity.public_key().verify_signature(&public, &signature) { return Err("invalid prekey signature"); }
    }
    let encrypted_name = STANDARD.decode(request["accountAttributes"]["name"].as_str().ok_or("missing encrypted name")?).map_err(|_| "invalid name encoding")?;
    let name = proto::DeviceName::decode(encrypted_name.as_slice()).map_err(|_| "invalid name proto")?;
    let ephemeral = libsignal_protocol::PublicKey::deserialize(name.ephemeral_public.as_deref().ok_or("missing ephemeral public key")?).map_err(|_| "invalid ephemeral public key")?;
    let shared = identity.private_key().calculate_agreement(&ephemeral).map_err(|_| "name decryption agreement failed")?;
    let synthetic_iv = name.synthetic_iv.ok_or("missing synthetic IV")?;
    let cipher_key = hmac(&hmac(&shared, b"cipher"), &synthetic_iv);
    let mut plaintext = name.ciphertext.ok_or("missing name ciphertext")?;
    Aes256Ctr::new(&cipher_key.into(), &[0u8; 16].into()).apply_keystream(&mut plaintext);
    if plaintext != b"Jibo" || hmac(&hmac(&shared, b"auth"), &plaintext)[..16] != synthetic_iv {
        return Err("device name cryptographic round trip failed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn linked_device_request_and_signed_prekeys() { super::check_registration().unwrap(); }
}
