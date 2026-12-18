// SPDX-License-Identifier: AGPL-3.0-only
//! Serializable Signal protocol state. A whole transaction is persisted before an incoming
//! envelope is acknowledged or an outgoing ciphertext is sent.
use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use libsignal_protocol::{
    self as signal, Direction, GenericSignedPreKey, IdentityChange, IdentityKey, IdentityKeyPair,
    IdentityKeyStore, KyberPreKeyId, KyberPreKeyRecord, KyberPreKeyStore, PreKeyId, PreKeyRecord,
    PreKeyStore, ProtocolAddress, PublicKey, SessionRecord, SessionStore, SignalProtocolError,
    SignedPreKeyId, SignedPreKeyRecord, SignedPreKeyStore, SenderKeyRecord, SenderKeyStore,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
type Result<T> = std::result::Result<T, SignalProtocolError>;

fn decode(s: &str) -> Result<Vec<u8>> {
    STANDARD
        .decode(s)
        .map_err(|_| SignalProtocolError::InvalidProtobufEncoding)
}
fn address_key(address: &ProtocolAddress) -> String {
    format!("{}.{}", address.name(), u32::from(address.device_id()))
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Identities {
    identity: String,
    registration_id: u32,
    known: BTreeMap<String, String>,
}
#[async_trait(?Send)]
impl IdentityKeyStore for Identities {
    async fn get_identity_key_pair(&self) -> Result<IdentityKeyPair> {
        IdentityKeyPair::try_from(decode(&self.identity)?.as_slice())
    }
    async fn get_local_registration_id(&self) -> Result<u32> {
        Ok(self.registration_id)
    }
    async fn save_identity(
        &mut self,
        address: &ProtocolAddress,
        identity: &IdentityKey,
    ) -> Result<IdentityChange> {
        // One Signal account has one identity across devices. Reject changed identities until explicitly verified.
        if !self
            .is_trusted_identity(address, identity, Direction::Receiving)
            .await?
        {
            return Err(SignalProtocolError::UntrustedIdentity(address.clone()));
        }
        self.known.insert(
            address.name().to_owned(),
            STANDARD.encode(identity.serialize()),
        );
        Ok(IdentityChange::NewOrUnchanged)
    }
    async fn is_trusted_identity(
        &self,
        address: &ProtocolAddress,
        identity: &IdentityKey,
        _: Direction,
    ) -> Result<bool> {
        Ok(self
            .get_identity(address)
            .await?
            .is_none_or(|key| &key == identity))
    }
    async fn get_identity(&self, address: &ProtocolAddress) -> Result<Option<IdentityKey>> {
        self.known
            .get(address.name())
            .map(|s| IdentityKey::decode(&decode(s)?))
            .transpose()
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Sessions(BTreeMap<String, String>);
impl Sessions {
    pub fn remove(&mut self, address: &ProtocolAddress) {
        self.0.remove(&address_key(address));
    }
    pub fn devices(&self, peer: &str) -> Vec<signal::DeviceId> {
        let prefix = format!("{peer}.");
        self.0
            .keys()
            .filter_map(|key| key.strip_prefix(&prefix)?.parse::<u8>().ok())
            .filter_map(|id| signal::DeviceId::new(id).ok())
            .collect()
    }
}
#[async_trait(?Send)]
impl SessionStore for Sessions {
    async fn load_session(&self, address: &ProtocolAddress) -> Result<Option<SessionRecord>> {
        self.0
            .get(&address_key(address))
            .map(|s| SessionRecord::deserialize(&decode(s)?))
            .transpose()
    }
    async fn store_session(
        &mut self,
        address: &ProtocolAddress,
        record: &SessionRecord,
    ) -> Result<()> {
        self.0
            .insert(address_key(address), STANDARD.encode(record.serialize()?));
        Ok(())
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct PreKeys(pub BTreeMap<u32, String>);
#[async_trait(?Send)]
impl PreKeyStore for PreKeys {
    async fn get_pre_key(&self, id: PreKeyId) -> Result<PreKeyRecord> {
        PreKeyRecord::deserialize(&decode(
            self.0
                .get(&u32::from(id))
                .ok_or(SignalProtocolError::InvalidPreKeyId)?,
        )?)
    }
    async fn save_pre_key(&mut self, id: PreKeyId, record: &PreKeyRecord) -> Result<()> {
        self.0
            .insert(id.into(), STANDARD.encode(record.serialize()?));
        Ok(())
    }
    async fn remove_pre_key(&mut self, id: PreKeyId) -> Result<()> {
        self.0.remove(&id.into());
        Ok(())
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct SignedKeys(BTreeMap<u32, String>);
impl SignedKeys {
    pub async fn first(&self) -> Result<SignedPreKeyRecord> {
        self.get_signed_pre_key(
            (*self
                .0
                .keys()
                .next()
                .ok_or(SignalProtocolError::InvalidSignedPreKeyId)?)
            .into(),
        )
        .await
    }
}
#[async_trait(?Send)]
impl SignedPreKeyStore for SignedKeys {
    async fn get_signed_pre_key(&self, id: SignedPreKeyId) -> Result<SignedPreKeyRecord> {
        SignedPreKeyRecord::deserialize(&decode(
            self.0
                .get(&u32::from(id))
                .ok_or(SignalProtocolError::InvalidSignedPreKeyId)?,
        )?)
    }
    async fn save_signed_pre_key(
        &mut self,
        id: SignedPreKeyId,
        record: &SignedPreKeyRecord,
    ) -> Result<()> {
        self.0
            .insert(id.into(), STANDARD.encode(record.serialize()?));
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct KyberKeys {
    pub keys: BTreeMap<u32, String>,
    pub last_resort: u32,
    used: BTreeSet<String>,
}
#[async_trait(?Send)]
impl KyberPreKeyStore for KyberKeys {
    async fn get_kyber_pre_key(&self, id: KyberPreKeyId) -> Result<KyberPreKeyRecord> {
        KyberPreKeyRecord::deserialize(&decode(
            self.keys
                .get(&u32::from(id))
                .ok_or(SignalProtocolError::InvalidKyberPreKeyId)?,
        )?)
    }
    async fn save_kyber_pre_key(
        &mut self,
        id: KyberPreKeyId,
        record: &KyberPreKeyRecord,
    ) -> Result<()> {
        self.keys
            .insert(id.into(), STANDARD.encode(record.serialize()?));
        Ok(())
    }
    async fn mark_kyber_pre_key_used(
        &mut self,
        id: KyberPreKeyId,
        signed: SignedPreKeyId,
        base: &PublicKey,
    ) -> Result<()> {
        let id: u32 = id.into();
        if id != self.last_resort {
            self.keys
                .remove(&id)
                .ok_or(SignalProtocolError::InvalidKyberPreKeyId)?;
            return Ok(());
        }
        let fingerprint = format!(
            "{}:{}:{}",
            id,
            u32::from(signed),
            STANDARD.encode(base.serialize())
        );
        if !self.used.insert(fingerprint) {
            return Err(SignalProtocolError::InvalidMessage(
                signal::CiphertextMessageType::PreKey,
                "reused base key".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct SenderKeys(BTreeMap<String,String>);

#[async_trait(?Send)]
impl SenderKeyStore for SenderKeys {
    async fn store_sender_key(&mut self, sender:&ProtocolAddress, distribution_id:uuid::Uuid, record:&SenderKeyRecord)->Result<()>{
        let key=format!("{}:{}",address_key(sender),distribution_id);
        self.0.insert(key,STANDARD.encode(record.serialize()?));
        Ok(())
    }
    async fn load_sender_key(&mut self,sender:&ProtocolAddress,distribution_id:uuid::Uuid)->Result<Option<SenderKeyRecord>>{
        let key=format!("{}:{}",address_key(sender),distribution_id);
        self.0.get(&key).map(|value|SenderKeyRecord::deserialize(&decode(value)?)).transpose()
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ProtocolState {
    pub identities: Identities,
    pub sessions: Sessions,
    #[serde(default)]
    pub sender_keys: SenderKeys,
    pub prekeys: PreKeys,
    pub signed: SignedKeys,
    pub kyber: KyberKeys,
    #[serde(default)]
    pub next_ec_id: u32,
    #[serde(default)]
    pub next_kem_id: u32,
}
impl ProtocolState {
    pub async fn new(
        identity: IdentityKeyPair,
        reg_id: u32,
        signed: SignedPreKeyRecord,
        kyber: KyberPreKeyRecord,
    ) -> Result<Self> {
        let last_resort = u32::from(kyber.id()?);
        let mut state = Self {
            identities: Identities {
                identity: STANDARD.encode(identity.serialize()),
                registration_id: reg_id,
                known: BTreeMap::new(),
            },
            sessions: Sessions::default(),
            sender_keys: SenderKeys::default(),
            prekeys: PreKeys::default(),
            signed: SignedKeys::default(),
            next_ec_id: 0,
            next_kem_id: 0,
            kyber: KyberKeys {
                keys: BTreeMap::new(),
                last_resort,
                used: BTreeSet::new(),
            },
        };
        state
            .signed
            .save_signed_pre_key(signed.id()?, &signed)
            .await?;
        state.kyber.save_kyber_pre_key(kyber.id()?, &kyber).await?;
        Ok(state)
    }
}
