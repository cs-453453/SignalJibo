// Copyright 2020-2026 Signal Messenger, LLC
// SPDX-License-Identifier: AGPL-3.0-only
//! Signal Desktop's text Content and padding format, using the exact upstream
//! SignalService protocol schema and native libsignal session encryption.
use crate::provisioning::proto;
use libsignal_protocol::{
    CiphertextMessage, DeviceId, GenericSignedPreKey, IdentityKeyPair, InMemSignalProtocolStore,
    KeyPair, KyberPreKeyRecord, KyberPreKeyStore, PreKeyBundle, PreKeyRecord, PreKeyStore,
    ProtocolAddress, SignedPreKeyRecord, SignedPreKeyStore, Timestamp, kem, message_decrypt,
    message_encrypt, process_prekey_bundle,
};
use prost::Message as _;
use std::time::SystemTime;

const PADDING_BLOCK: usize = 80;

pub(crate) fn pad(message: &[u8]) -> Vec<u8> {
    // Desktop's getPaddedMessageLength takes messageLength + 1, then includes
    // the terminator. The wire format is therefore one byte short of a block.
    let size = (message.len() + 2).div_ceil(PADDING_BLOCK) * PADDING_BLOCK - 1;
    let mut padded = vec![0; size];
    padded[..message.len()].copy_from_slice(message);
    padded[message.len()] = 0x80;
    padded
}

pub(crate) fn unpad(message: &[u8]) -> Result<&[u8], &'static str> {
    let end = message
        .iter()
        .rposition(|&byte| byte != 0)
        .ok_or("Missing text padding terminator")?;
    if message[end] != 0x80 {
        return Err("Invalid message padding");
    }
    Ok(&message[..end])
}

pub(crate) fn encode_text(body: &str, timestamp: u64) -> Result<Vec<u8>, &'static str> {
    if body.trim().is_empty() || body.len() > 2048 || timestamp == 0 {
        return Err("Invalid text message");
    }
    let message = proto::Content {
        content: Some(proto::content::Content::DataMessage(proto::DataMessage {
            body: Some(body.to_owned()),
            timestamp: Some(timestamp),
            ..Default::default()
        })),
        ..Default::default()
    };
    Ok(pad(&message.encode_to_vec()))
}

pub(crate) fn decode_text(padded: &[u8]) -> Result<(String, u64), &'static str> {
    let content = proto::Content::decode(unpad(padded)?).map_err(|_| "Invalid message content")?;
    let Some(proto::content::Content::DataMessage(data)) = content.content else {
        return Err("Unsupported message type");
    };
    decode_data_text(data)
}

pub(crate) fn decode_data_text(data: proto::DataMessage) -> Result<(String, u64), &'static str> {
    // Do not accidentally treat group or expiring content as an ordinary direct message.
    if data.group_v2.is_some()
        || !data.attachments.is_empty()
        || data.flags.unwrap_or_default() != 0
        || data.expire_timer.unwrap_or_default() != 0
        || data.is_view_once.unwrap_or_default()
    {
        return Err("Unsupported message features");
    }
    let body = data
        .body
        .filter(|body| !body.trim().is_empty())
        .ok_or("Missing text body")?;
    let timestamp = data
        .timestamp
        .filter(|value| *value > 0)
        .ok_or("Missing message timestamp")?;
    Ok((body, timestamp))
}

async fn encrypt(
    store: &mut InMemSignalProtocolStore,
    from: &ProtocolAddress,
    to: &ProtocolAddress,
    body: &str,
    timestamp: u64,
) -> Result<CiphertextMessage, &'static str> {
    let content = encode_text(body, timestamp)?;
    message_encrypt(
        &content,
        to,
        from,
        &mut store.session_store,
        &mut store.identity_store,
        SystemTime::now(),
        &mut rand::rng(),
    )
    .await
    .map_err(|_| "Could not encrypt text")
}

async fn decrypt(
    store: &mut InMemSignalProtocolStore,
    from: &ProtocolAddress,
    to: &ProtocolAddress,
    message: &CiphertextMessage,
) -> Result<(String, u64), &'static str> {
    let plaintext = message_decrypt(
        message,
        from,
        to,
        &mut store.session_store,
        &mut store.identity_store,
        &mut store.pre_key_store,
        &store.signed_pre_key_store,
        &mut store.kyber_pre_key_store,
        &mut rand::rng(),
    )
    .await
    .map_err(|_| "Could not decrypt text")?;
    decode_text(&plaintext)
}

/// Two synthetic identities use the same PQXDH / ratchet primitives as the
/// desktop client to send text in both directions, independently of any account.
pub async fn check_text() -> Result<(), &'static str> {
    let mut rng = rand::rng();
    let alice_id = IdentityKeyPair::generate(&mut rng);
    let bob_id = IdentityKeyPair::generate(&mut rng);
    let alice_address = ProtocolAddress::new(
        "00000000-0000-0000-0000-000000000001".into(),
        DeviceId::new(1).unwrap(),
    );
    let bob_address = ProtocolAddress::new(
        "00000000-0000-0000-0000-000000000002".into(),
        DeviceId::new(1).unwrap(),
    );
    let mut alice =
        InMemSignalProtocolStore::new(alice_id, 11).map_err(|_| "Could not create test Alice")?;
    let mut bob =
        InMemSignalProtocolStore::new(bob_id, 22).map_err(|_| "Could not create test Bob")?;
    let prekey = KeyPair::generate(&mut rng);
    let signed = KeyPair::generate(&mut rng);
    let kyber =
        KyberPreKeyRecord::generate(kem::KeyType::Kyber1024, 3.into(), bob_id.private_key())
            .map_err(|_| "Could not generate test Kyber prekey")?;
    let signature = bob_id
        .private_key()
        .calculate_signature(&signed.public_key.serialize(), &mut rng)
        .map_err(|_| "Could not sign test prekey")?;
    let bundle = PreKeyBundle::new(
        22,
        DeviceId::new(1).unwrap(),
        Some((1.into(), prekey.public_key)),
        2.into(),
        signed.public_key,
        signature.to_vec(),
        3.into(),
        kyber.public_key().map_err(|_| "Invalid Kyber key")?,
        kyber.signature().map_err(|_| "Invalid Kyber signature")?,
        *bob_id.identity_key(),
    )
    .map_err(|_| "Invalid test bundle")?;
    bob.save_pre_key(1.into(), &PreKeyRecord::new(1.into(), &prekey))
        .await
        .map_err(|_| "Could not store prekey")?;
    bob.save_signed_pre_key(
        2.into(),
        &SignedPreKeyRecord::new(
            2.into(),
            Timestamp::from_epoch_millis(1),
            &signed,
            &signature,
        ),
    )
    .await
    .map_err(|_| "Could not store signed prekey")?;
    bob.save_kyber_pre_key(3.into(), &kyber)
        .await
        .map_err(|_| "Could not store Kyber prekey")?;
    process_prekey_bundle(
        &bob_address,
        &alice_address,
        &mut alice.session_store,
        &mut alice.identity_store,
        &bundle,
        SystemTime::now(),
        &mut rng,
    )
    .await
    .map_err(|_| "Could not establish native encrypted session")?;
    let outgoing = encrypt(
        &mut alice,
        &alice_address,
        &bob_address,
        "Hello from Jibo!",
        100,
    )
    .await?;
    let received = decrypt(&mut bob, &alice_address, &bob_address, &outgoing).await?;
    if received != ("Hello from Jibo!".into(), 100) {
        return Err("Decrypted text did not match");
    }
    if decrypt(&mut bob, &alice_address, &bob_address, &outgoing)
        .await
        .is_ok()
    {
        return Err("Replayed ciphertext accepted");
    }
    let reply = encrypt(&mut bob, &bob_address, &alice_address, "Hello back!", 101).await?;
    if decrypt(&mut alice, &bob_address, &alice_address, &reply).await?
        != ("Hello back!".into(), 101)
    {
        return Err("Ratchet reply did not match");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn desktop_padding_boundaries_and_corrupt_padding() {
        for length in [1, 77, 78, 79, 80, 159, 160] {
            let input = vec![1; length];
            let padded = pad(&input);
            assert_eq!((padded.len() + 1) % PADDING_BLOCK, 0);
            assert_eq!(unpad(&padded).unwrap(), input);
        }
        assert!(unpad(&[1, 2, 0]).is_err());
    }
    #[tokio::test]
    async fn text_encryption_and_ratchet_reply() {
        check_text().await.unwrap();
    }
}
