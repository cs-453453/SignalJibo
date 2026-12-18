// SPDX-License-Identifier: AGPL-3.0-only
//! Authenticated direct-message transport, persisted protocol state and a small
//! JSON-line interface for the BEam skill. Uses Signal's upstream gRPC APIs.
use crate::{account_state::AccountState, protocol_store::ProtocolState, provisioning::proto};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use libsignal_net::{
    chat::{
        AuthenticatedChatHeaders, ChatConnection, GrpcBody, LanguageList,
        server_requests::ServerEvent,
    },
    env::constants::CHAT_WEBSOCKET_PATH,
    infra::http_client::Http2Client,
};
use libsignal_net_chat::{
    api::{
        Auth, RequestError, Unauth,
        messages::{AuthenticatedChatApi, SingleOutboundMessage, UnsealedSendFailure},
        usernames::UnauthenticatedChatApi,
    },
    grpc::keys::{DeviceSpecifier, PublicEcPreKey, PublicKemPreKey},
};
use libsignal_protocol::IdentityKeyStore;
use libsignal_protocol::{
    Aci, CiphertextMessage, DeviceId, GenericSignedPreKey, IdentityKeyPair, KeyPair,
    KyberPreKeyRecord, KyberPreKeyStore, PreKeyRecord, PreKeyStore, ProtocolAddress, ServiceId,
    ServiceIdKind, SessionStore, SignedPreKeyRecord, Timestamp, kem, message_decrypt,
    message_encrypt, process_prekey_bundle,
};
use prost::Message;
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{BTreeMap,BTreeSet},
    io::{BufRead, Write},
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::mpsc;

type Api = Auth<Http2Client<GrpcBody>>;
const KEY_COUNT: usize = 20;

#[derive(Clone, Serialize, Deserialize)]
struct ChatState {
    aci: ProtocolState,
    pni: Option<ProtocolState>,
    history: Vec<History>,
    #[serde(default)]
    contacts: BTreeMap<String, String>,
    #[serde(default)]
    contact_sync_requested: u64,
    #[serde(default)]
    pending_contact_sync: Option<String>,
    #[serde(default)]
    contact_expiry: BTreeMap<String,u32>,
    #[serde(default)]
    blocked_peers: BTreeSet<String>,
    #[serde(default)]
    read_receipts_enabled: Option<bool>,
    #[serde(default)]
    profile_keys: BTreeMap<String, String>,
    #[serde(default)]
    profile_names: BTreeMap<String, String>,
    #[serde(skip)]
    profile_attempts: BTreeMap<String, String>,
    seen: Vec<String>,
    #[serde(default)]
    pending_delivery_receipts: BTreeMap<String, Vec<u64>>,
    #[serde(skip)]
    call_notice: Option<Value>,
    #[serde(skip)]
    call_signal: Option<Value>,
}
#[derive(Clone, Serialize, Deserialize)]
struct History {
    peer: String,
    body: String,
    timestamp: u64,
    outgoing: bool,
    status: String,
    #[serde(default)]
    attachments: Vec<String>,
}
struct Account {
    aci: Aci,
    pni: Option<libsignal_protocol::Pni>,
    device: DeviceId,
    password: String,
    number: Option<String>,
    profile_key: [u8; 32],
}

fn bytes(value: &Value) -> Result<Vec<u8>, &'static str> {
    STANDARD
        .decode(value.as_str().ok_or("Missing key")?)
        .map_err(|_| "Invalid key encoding")
}
fn account(value: &Value) -> Result<Account, &'static str> {
    let aci = Aci::parse_from_service_id_string(value["aci"].as_str().ok_or("Missing ACI")?)
        .ok_or("Invalid ACI")?;
    let pni = value["pni"]
        .as_str()
        .map(|id| {
            libsignal_protocol::Pni::parse_from_service_id_string(&format!("PNI:{id}"))
                .ok_or("Invalid PNI")
        })
        .transpose()?;
    let device = DeviceId::new(
        value["deviceId"]
            .as_u64()
            .and_then(|id| u8::try_from(id).ok())
            .ok_or("Invalid device ID")?,
    )
    .map_err(|_| "Invalid device ID")?;
    let password = value["password"]
        .as_str()
        .ok_or("Missing password")?
        .to_owned();
    Ok(Account {
        aci,
        pni,
        device,
        password,
        number: value["number"].as_str().map(str::to_owned),
        profile_key: bytes(&value["profileKey"])?
            .try_into()
            .map_err(|_| "Invalid own profile key")?,
    })
}
async fn initialize_keys(value: &Value) -> Result<ProtocolState, &'static str> {
    let identity = IdentityKeyPair::try_from(bytes(&value["identity"])?.as_slice())
        .map_err(|_| "Invalid identity")?;
    let registration = value["registrationId"]
        .as_u64()
        .and_then(|id| u32::try_from(id).ok())
        .ok_or("Invalid registration")?;
    let signed = SignedPreKeyRecord::deserialize(&bytes(&value["signedPreKey"])?)
        .map_err(|_| "Invalid signed prekey")?;
    let kyber = KyberPreKeyRecord::deserialize(&bytes(&value["kyberPreKey"])?)
        .map_err(|_| "Invalid last resort key")?;
    ProtocolState::new(identity, registration, signed, kyber)
        .await
        .map_err(|_| "Invalid protocol keys")
}

struct KeyBatch {
    ec: Vec<u32>,
    kem: Vec<u32>,
}
async fn generate_keys(state: &mut ProtocolState) -> Result<KeyBatch, &'static str> {
    let identity = state
        .identities
        .get_identity_key_pair()
        .await
        .map_err(|_| "Invalid local identity")?;
    let mut rng = rand::rng();
    if state.next_ec_id == 0 {
        state.next_ec_id = rng.random_range(1..0xffff00u32);
    }
    if state.next_kem_id == 0 {
        state.next_kem_id = rng.random_range(1..0xffff00u32);
    }
    let mut batch = KeyBatch {
        ec: Vec::new(),
        kem: Vec::new(),
    };
    for _ in 0..KEY_COUNT {
        while state.prekeys.0.contains_key(&state.next_ec_id) {
            state.next_ec_id = state.next_ec_id % 0xfffffe + 1;
        }
        let id = state.next_ec_id;
        state.next_ec_id = id % 0xfffffe + 1;
        let key = PreKeyRecord::new(id.into(), &KeyPair::generate(&mut rng));
        state
            .prekeys
            .save_pre_key(id.into(), &key)
            .await
            .map_err(|_| "Could not save prekeys")?;
        batch.ec.push(id);
        while state.next_kem_id == state.kyber.last_resort
            || state.kyber.keys.contains_key(&state.next_kem_id)
        {
            state.next_kem_id = state.next_kem_id % 0xfffffe + 1;
        }
        let id = state.next_kem_id;
        state.next_kem_id = id % 0xfffffe + 1;
        let key =
            KyberPreKeyRecord::generate(kem::KeyType::Kyber1024, id.into(), identity.private_key())
                .map_err(|_| "Could not generate Kyber key")?;
        state
            .kyber
            .save_kyber_pre_key(id.into(), &key)
            .await
            .map_err(|_| "Could not save Kyber keys")?;
        batch.kem.push(id);
    }
    Ok(batch)
}
async fn load(store: &AccountState, value: &Value) -> Result<ChatState, &'static str> {
    if let Some(state) = store.load_chat()? {
        return Ok(state);
    }
    let aci = initialize_keys(&value["aciKeys"]).await?;
    let pni = if value["pniKeys"].is_null() {
        None
    } else {
        Some(initialize_keys(&value["pniKeys"]).await?)
    };
    let state = ChatState {
        aci,
        pni,
        history: Vec::new(),
        contacts: BTreeMap::new(),
        contact_sync_requested: 0,
        pending_contact_sync: None,
        contact_expiry: BTreeMap::new(),
        blocked_peers: BTreeSet::new(),
        read_receipts_enabled: None,
        profile_keys: BTreeMap::new(),
        profile_names: BTreeMap::new(),
        profile_attempts: BTreeMap::new(),
        seen: Vec::new(),
        pending_delivery_receipts: BTreeMap::new(),
        call_notice: None,
        call_signal: None,
    };
    store.save_chat(&state)?;
    Ok(state)
}
async fn upload_keys(
    api: &Api,
    kind: ServiceIdKind,
    state: &ProtocolState,
    batch: &KeyBatch,
) -> Result<(), &'static str> {
    let ec: Vec<_> = state
        .prekeys
        .0
        .iter()
        .filter(|(id, _)| batch.ec.contains(id))
        .map(|(id, s)| -> Result<_, &'static str> {
            let record =
                PreKeyRecord::deserialize(&STANDARD.decode(s).map_err(|_| "Invalid local key")?)
                    .map_err(|_| "Invalid local key")?;
            Ok((*id, record.public_key().map_err(|_| "Invalid public key")?))
        })
        .collect::<Result<_, _>>()?;
    let pq: Vec<_> = state
        .kyber
        .keys
        .iter()
        .filter(|(id, _)| batch.kem.contains(id))
        .map(|(id, s)| -> Result<_, &'static str> {
            let record = KyberPreKeyRecord::deserialize(
                &STANDARD.decode(s).map_err(|_| "Invalid local KEM key")?,
            )
            .map_err(|_| "Invalid local KEM key")?;
            Ok((
                *id,
                record.public_key().map_err(|_| "Invalid KEM public key")?,
                record.signature().map_err(|_| "Invalid KEM signature")?,
            ))
        })
        .collect::<Result<_, _>>()?;
    if !ec.is_empty() {
        api.set_one_time_ec_pre_keys(
            kind,
            ec.iter().map(|(id, key)| PublicEcPreKey {
                key_id: (*id).into(),
                public_key: key,
            }),
        )
        .await
        .map_err(|_| "Signal could not register EC prekeys")?;
    }
    if !pq.is_empty() {
        api.set_one_time_kem_pre_keys(
            kind,
            pq.iter().map(|(id, key, sig)| PublicKemPreKey {
                key_id: (*id).into(),
                public_key: key,
                signature: Cow::Borrowed(sig),
            }),
        )
        .await
        .map_err(|_| "Signal could not register Kyber prekeys")?;
    }
    Ok(())
}
async fn refresh_keys(
    api: &Api,
    store: &AccountState,
    state: &mut ChatState,
) -> Result<(), &'static str> {
    let counts = api
        .get_pre_key_count()
        .await
        .map_err(|_| "Could not check Signal prekeys")?;
    let aci = if counts.aci_ec_pre_key_count < 5 || counts.aci_kem_pre_key_count < 5 {
        Some(generate_keys(&mut state.aci).await?)
    } else {
        None
    };
    let pni = if let Some(protocol) = &mut state.pni {
        if counts.pni_ec_pre_key_count < 5 || counts.pni_kem_pre_key_count < 5 {
            Some(generate_keys(protocol).await?)
        } else {
            None
        }
    } else {
        None
    };
    // Persist newly generated private keys before uploading public halves. Old
    // private keys remain available for messages encrypted before replacement.
    store.save_chat(state)?;
    if let Some(batch) = aci {
        upload_keys(api, ServiceIdKind::Aci, &state.aci, &batch).await?;
    }
    if let Some(batch) = pni {
        upload_keys(
            api,
            ServiceIdKind::Pni,
            state.pni.as_ref().ok_or("Missing PNI keys")?,
            &batch,
        )
        .await?;
    }
    Ok(())
}

async fn refresh_profiles(api: &Api, store: &AccountState, state: &mut ChatState) -> bool {
    use libsignal_net_chat::grpc::profiles::AvatarCdnUrlValidationConfig;
    use zkgroup::profiles::ProfileKey;
    let Ok(prefixes) = serde_json::from_str::<Vec<String>>(include_str!("../cdn-urls.json")) else {
        return false;
    };
    let Ok(config) = AvatarCdnUrlValidationConfig::new(prefixes) else {
        return false;
    };
    let pending = state
        .profile_keys
        .iter()
        .filter(|(peer, key)| {
            !state.profile_names.contains_key(*peer)
                && state.profile_attempts.get(*peer) != Some(*key)
        })
        .take(1)
        .map(|(peer, key)| (peer.clone(), key.clone()))
        .collect::<Vec<_>>();
    let mut changed = false;
    for (peer, key) in pending {
        state.profile_attempts.insert(peer.clone(), key.clone());
        let Some(aci) = Aci::parse_from_service_id_string(&peer) else {
            continue;
        };
        let Ok(bytes) = STANDARD.decode(key) else {
            continue;
        };
        let Ok(bytes) = <[u8; 32]>::try_from(bytes) else {
            continue;
        };
        let key = ProfileKey::create(bytes);
        if let Ok(Ok(Some(profile))) = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            api.get_profile(aci, &key, None, &config),
        )
        .await
        {
            let address =
                ProtocolAddress::new(peer.clone(), DeviceId::new(1).expect("primary device"));
            let known = state
                .aci
                .identities
                .get_identity(&address)
                .await
                .ok()
                .flatten();
            if known.as_ref() != Some(&profile.identity_key) {
                continue;
            }
            let name = format!(
                "{} {}",
                profile.profile.given_name, profile.profile.family_name
            )
            .trim()
            .to_owned();
            if !name.is_empty() {
                state.profile_names.insert(peer, name);
                changed = true;
            }
        }
    }
    changed && store.save_chat(state).is_ok()
}

async fn resolve_username(value: &str) -> Result<Aci, &'static str> {
    let username = usernames::Username::new(value).map_err(|_| "Enter a valid Signal username")?;
    let socket = crate::network::connect(CHAT_WEBSOCKET_PATH, Box::new(|_| {}), None).await?;
    let api = Unauth(
        socket
            .shared_h2_connection()
            .ok_or("Signal username lookup unavailable")?,
    );
    let result = api
        .look_up_username_hash(&username.hash())
        .await
        .map_err(|_| "Could not look up username");
    socket.disconnect().await;
    result?.ok_or("Signal username not found")
}

async fn connection(
    account: &Account,
) -> Result<(ChatConnection, mpsc::Receiver<ServerEvent>), &'static str> {
    let (tx, rx) = mpsc::channel(256);
    let headers = AuthenticatedChatHeaders {
        aci: account.aci,
        device_id: account.device,
        password: account.password.clone(),
        receive_stories: false.into(),
        languages: LanguageList::default(),
    };
    let socket = crate::network::connect(
        CHAT_WEBSOCKET_PATH,
        Box::new(move |event| {
            if let Ok(event) = ServerEvent::try_from(event) {
                if let Err(mpsc::error::TrySendError::Full(ServerEvent::IncomingMessage {
                    send_ack,
                    ..
                })) = tx.try_send(event)
                {
                    let _ = send_ack(http::StatusCode::SERVICE_UNAVAILABLE);
                }
            }
        }),
        Some(headers.into()),
    )
    .await?;
    Ok((socket, rx))
}
fn now() -> Result<u64, &'static str> {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "Invalid robot clock")?
            .as_millis(),
    )
    .map_err(|_| "Invalid robot clock")
}
fn emit(value: Value) {
    println!("{value}");
    let _ = std::io::stdout().flush();
}
fn history(state: &ChatState) {
    let mut names = state.profile_names.clone();
    names.extend(state.contacts.clone());
    let messages: Vec<_> = state.history.iter().map(|item| json!({
        "peer":item.peer,"body":item.body,"timestamp":item.timestamp,"outgoing":item.outgoing,"status":item.status,
        "attachments":item.attachments.iter().filter_map(|encoded| decode_pointer(encoded).ok())
            .map(|pointer| json!({"type":pointer.content_type,"size":pointer.size})).collect::<Vec<_>>()
    })).collect();
    emit(json!({"event":"history", "messages": messages,"contacts":names,"blocked":state.blocked_peers}));
}
fn save_message(state: &mut ChatState, item: History) {
    // Bound the local history and keep duplicate delivery records separate.
    state.history.push(item);
    if state.history.len() > 100 {
        state.history.remove(0);
    }
}
fn service_id(binary: Option<&[u8]>, text: Option<&str>) -> Option<ServiceId> {
    binary
        .and_then(ServiceId::parse_from_service_id_binary)
        .or_else(|| text.and_then(ServiceId::parse_from_service_id_string))
}

async fn receive(
    state: &mut ChatState,
    account: &Account,
    envelope: &[u8],
    delivered: Timestamp,
) -> Result<(), &'static str> {
    let envelope = proto::Envelope::decode(envelope).map_err(|_| "Invalid incoming envelope")?;
    let guid = envelope.server_guid.clone().or_else(|| {
        envelope
            .server_guid_binary
            .as_ref()
            .map(|data| STANDARD.encode(data))
    });
    if guid.as_ref().is_some_and(|id| state.seen.contains(id)) {
        return Ok(());
    }
    let destination = service_id(
        envelope.destination_service_id_binary.as_deref(),
        envelope.destination_service_id.as_deref(),
    )
    .ok_or("Missing message destination")?;
    if envelope.r#type() == proto::envelope::Type::ServerDeliveryReceipt {
        if destination != ServiceId::from(account.aci) {
            return Err("Delivery receipt for a different account");
        }
        if let (Some(sender),Some(timestamp))=(service_id(envelope.source_service_id_binary.as_deref(),envelope.source_service_id.as_deref()),envelope.client_timestamp) {
            apply_receipt(state,&sender.service_id_string(),proto::receipt_message::Type::Delivery,&[timestamp]);
        }
        return Ok(());
    }
    let protocol = if destination == ServiceId::from(account.aci) {
        &mut state.aci
    } else if account
        .pni
        .is_some_and(|pni| destination == ServiceId::from(pni))
    {
        state.pni.as_mut().ok_or("No PNI protocol state")?
    } else {
        return Err("Message for a different account");
    };
    let local = ProtocolAddress::new(destination.service_id_string(), account.device);
    let data = envelope
        .content
        .as_deref()
        .ok_or("Missing message ciphertext")?;
    let (peer, remote_device, plaintext) = if envelope.r#type()
        == proto::envelope::Type::UnidentifiedSender
    {
        // Validate the sender certificate against all exact production trust roots pinned by Desktop.
        let roots: Vec<String> = serde_json::from_str(include_str!("../trust-roots.json"))
            .map_err(|_| "Invalid trust roots")?;
        let usmc = libsignal_protocol::sealed_sender_decrypt_to_usmc(data, &protocol.identities)
            .await
            .map_err(|_| "Could not open sealed sender message")?;
        let cert = usmc
            .sender()
            .map_err(|_| "Invalid sealed sender certificate")?;
        let root = roots
            .iter()
            .filter_map(|s| STANDARD.decode(s).ok())
            .filter_map(|s| libsignal_protocol::PublicKey::deserialize(&s).ok())
            .find(|root| cert.validate(root, delivered).unwrap_or(false))
            .ok_or("Untrusted sealed sender certificate")?;
        let result = libsignal_protocol::sealed_sender_decrypt(
            data,
            &root,
            delivered,
            account.number.clone(),
            account.aci.service_id_string(),
            account.device,
            &mut protocol.identities,
            &mut protocol.sessions,
            &mut protocol.prekeys,
            &protocol.signed,
            &mut protocol.kyber,
        )
        .await
        .map_err(|_| "Could not decrypt sealed sender message")?;
        (result.sender_uuid, result.device_id, result.message)
    } else {
        let peer = service_id(
            envelope.source_service_id_binary.as_deref(),
            envelope.source_service_id.as_deref(),
        )
        .ok_or("Missing message sender")?
        .service_id_string();
        let device = DeviceId::new(
            u8::try_from(envelope.source_device_id.unwrap_or(0))
                .map_err(|_| "Invalid sender device")?,
        )
        .map_err(|_| "Invalid sender device")?;
        let remote = ProtocolAddress::new(peer.clone(), device);
        let cipher = match envelope.r#type() {
            proto::envelope::Type::DoubleRatchet => CiphertextMessage::SignalMessage(
                libsignal_protocol::SignalMessage::try_from(data)
                    .map_err(|_| "Invalid signal message")?,
            ),
            proto::envelope::Type::PrekeyMessage => CiphertextMessage::PreKeySignalMessage(
                libsignal_protocol::PreKeySignalMessage::try_from(data)
                    .map_err(|_| "Invalid prekey message")?,
            ),
            _ => return Err("Unsupported incoming envelope"),
        };
        let plain = message_decrypt(
            &cipher,
            &remote,
            &local,
            &mut protocol.sessions,
            &mut protocol.identities,
            &mut protocol.prekeys,
            &protocol.signed,
            &mut protocol.kyber,
            &mut rand::rng(),
        )
        .await
        .map_err(|_| "Could not decrypt incoming message")?;
        (peer, device, plain)
    };
    // Forward authenticated one-to-one call signaling to the optional native media engine.
    if peer == account.aci.service_id_string() {
        let source = ProtocolAddress::new(peer.clone(), remote_device);
        let identity = protocol
            .identities
            .get_identity(&source)
            .await
            .map_err(|_| "Could not load linked device identity")?;
        let own = protocol
            .identities
            .get_identity_key_pair()
            .await
            .map_err(|_| "Could not load own identity")?;
        if identity.as_ref() != Some(own.identity_key()) {
            return Err("Unexpected linked-device identity");
        }
    }
    if state.blocked_peers.contains(&peer) {
        if let Some(guid)=guid {
            state.seen.push(guid);
            if state.seen.len()>2000{state.seen.remove(0);}
        }
        return Ok(());
    }
    if let Some(mut signal) = media_signal(
        &plaintext,
        &peer,
        account.device,
        remote_device,
        envelope.server_timestamp.or(envelope.client_timestamp),
        now()?,
    ) {
        let address = ProtocolAddress::new(peer.clone(), remote_device);
        let remote = protocol
            .identities
            .get_identity(&address)
            .await
            .map_err(|_| "Could not load caller identity")?;
        let local = protocol
            .identities
            .get_identity_key_pair()
            .await
            .map_err(|_| "Could not load own identity")?;
        if let Some(remote) = remote {
            signal["remoteIdentity"] = json!(STANDARD.encode(remote.serialize()));
            signal["localIdentity"] = json!(STANDARD.encode(local.identity_key().serialize()));
            state.call_signal = Some(signal);
        }
    }
    // Unsupported but authenticated content still advances the ratchet. Do not expose its body.
    if let Some(notice) = call_notice(
        &plaintext,
        &peer,
        envelope.server_timestamp.or(envelope.client_timestamp),
        now()?,
        account.device,
    ) {
        state.call_notice = Some(notice);
    }
    if peer != account.aci.service_id_string() {
        if let Ok(content) =
            proto::Content::decode(crate::messages::unpad(&plaintext).unwrap_or_default())
        {
            if let Some(proto::content::Content::DataMessage(data)) = content.content {
                if data.group_v2.is_none() {
                    if let Some(key) = data.profile_key.filter(|key| key.len() == 32) {
                        let key = STANDARD.encode(key);
                        if state.profile_keys.get(&peer) != Some(&key) {
                            state.profile_keys.insert(peer.clone(), key);
                            state.profile_names.remove(&peer);
                        }
                    }
                }
            }
        }
    }
    if let Ok(content) = proto::Content::decode(crate::messages::unpad(&plaintext).unwrap_or_default()) {
        match content.content {
            Some(proto::content::Content::DataMessage(data)) => {
                if data.group_v2.is_none() && peer!=account.aci.service_id_string() {
                    if let Some(timer)=data.expire_timer {
                        state.contact_expiry.insert(peer.clone(),timer);
                    }
                }
                if let Some((body,timestamp,attachments)) = describe_data(data) {
                    save_message(state, History {peer:peer.clone(),body,timestamp,outgoing:false,status:"received".into(),attachments});
                    if envelope.r#type()==proto::envelope::Type::UnidentifiedSender && peer!=account.aci.service_id_string() {
                        let pending=state.pending_delivery_receipts.entry(peer.clone()).or_default();
                        if !pending.contains(&timestamp) && pending.len()<100 {pending.push(timestamp);}
                    }
                }
            }
            Some(proto::content::Content::ReceiptMessage(receipt)) => {
                if let Some(kind)=receipt.r#type.and_then(|kind|proto::receipt_message::Type::try_from(kind).ok()) {
                    apply_receipt(state,&peer,kind,&receipt.timestamp);
                }
            }
            Some(proto::content::Content::SyncMessage(sync)) if peer==account.aci.service_id_string() && u32::from(remote_device)==1 => {
                match sync.content {
                    Some(proto::sync_message::Content::Contacts(contacts))=>{
                        if let Some(pointer)=contacts.blob {
                            if pointer.size.is_some_and(|size|size as usize<=crate::attachments::MAX_MEDIA) {
                                state.pending_contact_sync=Some(STANDARD.encode(pointer.encode_to_vec()));
                            }
                        }
                    }
                    Some(proto::sync_message::Content::Blocked(blocked))=>{
                        state.blocked_peers=blocked_contacts(blocked);
                        state.blocked_peers.remove(&account.aci.service_id_string());
                        state.pending_delivery_receipts.retain(|peer,_|!state.blocked_peers.contains(peer));
                    }
                    Some(proto::sync_message::Content::Configuration(configuration))=>{
                        if configuration.read_receipts.is_some(){state.read_receipts_enabled=configuration.read_receipts;}
                    }
                    _=>{}
                }
            }
            _=>{}
        }
    }
    if peer == account.aci.service_id_string() && remote_device != account.device {
        if let Some(item) = decode_sent_sync(&plaintext) {
            if !state
                .history
                .iter()
                .any(|old| old.outgoing && old.peer == item.peer && old.timestamp == item.timestamp)
            {
                save_message(state, item);
            }
        }
    }
    if let Some(guid) = guid {
        state.seen.push(guid);
        if state.seen.len() > 2000 {
            state.seen.remove(0);
        }
    }
    Ok(())
}

fn parse_contacts(mut data:&[u8])->Result<Vec<(String,String,Option<u32>)>,&'static str>{
    let mut contacts=Vec::new();
    while !data.is_empty() {
        let length=prost::decode_length_delimiter(&mut data).map_err(|_| "Invalid contact sync framing")?;
        if length==0||length>data.len(){return Err("Invalid contact sync length");}
        let details=proto::ContactDetails::decode(&data[..length]).map_err(|_| "Invalid contact sync entry")?;
        data=&data[length..];
        let avatar=details.avatar.as_ref().and_then(|avatar|avatar.length).unwrap_or(0) as usize;
        if avatar>data.len(){return Err("Invalid contact avatar length");}
        data=&data[avatar..];
        let Some(aci)=service_id(details.aci_binary.as_deref(),details.aci.as_deref()) else {continue;};
        if !matches!(aci,ServiceId::Aci(_)){continue;}
        let id=aci.service_id_string();
        let name=details.name.filter(|name|!name.trim().is_empty()).or(details.number).unwrap_or_else(||id.clone());
        contacts.push((id,name.chars().take(100).collect(),details.expire_timer));
        if contacts.len()>10000{return Err("Contact sync is too large");}
    }
    Ok(contacts)
}
async fn download_contacts(encoded:&str)->Result<Vec<(String,String,Option<u32>)>,&'static str>{
    let pointer=decode_pointer(encoded)?;
    if pointer.size==Some(0){return Ok(Vec::new());}
    parse_contacts(&crate::attachments::download(&pointer).await?)
}
fn apply_contact_sync(store:&AccountState,state:&mut ChatState,account:&Account,contacts:Vec<(String,String,Option<u32>)>)->Result<(),&'static str>{
    for (peer,name,timer) in contacts {
        if peer==account.aci.service_id_string(){continue;}
        state.contacts.insert(peer.clone(),name);
        if let Some(timer)=timer{state.contact_expiry.insert(peer,timer);}
    }
    state.pending_contact_sync=None;
    store.save_chat(state)
}
fn launch_contact_download(state:&ChatState,active:&mut Option<String>,tx:&mpsc::Sender<(String,Result<Vec<(String,String,Option<u32>)>,&'static str>)>){
    let Some(encoded)=state.pending_contact_sync.clone() else{return;};
    if active.is_some(){return;}
    *active=Some(encoded.clone());
    let tx=tx.clone();
    tokio::spawn(async move{
        let result=download_contacts(&encoded).await;
        let _=tx.send((encoded,result)).await;
    });
}
fn blocked_contacts(blocked:proto::sync_message::Blocked)->BTreeSet<String>{
    let binary=blocked.acis_binary.iter().map(Vec::as_slice).chain(blocked.blocked_acis.iter().filter_map(|entry|entry.aci_binary.as_deref()));
    let ids=binary.filter_map(|bytes|ServiceId::parse_from_service_id_binary(bytes)).chain(blocked.acis.iter().filter_map(|id|ServiceId::parse_from_service_id_string(id)));
    ids.filter(|id|matches!(id,ServiceId::Aci(_))).map(|id|id.service_id_string()).collect()
}
async fn request_sync(api:&Api,store:&AccountState,state:&mut ChatState,account:&Account,kind:proto::sync_message::request::Type)->Result<(),&'static str>{
    let timestamp=now()?;
    let mut padding=vec![0;rand::rng().random_range(1..=512)];
    rand::rng().fill(padding.as_mut_slice());
    let content=proto::Content{content:Some(proto::content::Content::SyncMessage(proto::SyncMessage{
        content:Some(proto::sync_message::Content::Request(proto::sync_message::Request{r#type:Some(kind as i32)})),
        padding:Some(padding),..Default::default()
    })),..Default::default()};
    let payload=crate::messages::pad(&content.encode_to_vec());
    send_payload(api,store,state,account,&account.aci.service_id_string(),None,payload,timestamp,true).await
}
async fn request_contacts(api:&Api,store:&AccountState,state:&mut ChatState,account:&Account)->Result<(),&'static str>{
    use proto::sync_message::request::Type;
    request_sync(api,store,state,account,Type::Blocked).await?;
    request_sync(api,store,state,account,Type::Configuration).await?;
    request_sync(api,store,state,account,Type::Contacts).await?;
    state.contact_sync_requested=now()?;store.save_chat(state)
}
fn check_contact_timer(state:&ChatState,peer:&str)->Result<(),&'static str>{
    if state.blocked_peers.contains(peer){return Err("This Signal contact is blocked");}
    if state.contact_expiry.get(peer).is_some_and(|timer|*timer>0) {return Err("Disappearing chat messages are not yet supported on Jibo");}
    Ok(())
}

fn apply_receipt(state:&mut ChatState,peer:&str,kind:proto::receipt_message::Type,timestamps:&[u64]){
    if kind!=proto::receipt_message::Type::Delivery && state.read_receipts_enabled!=Some(true){return;}
    for item in &mut state.history {
        if !item.outgoing || item.peer!=peer || !timestamps.contains(&item.timestamp) {continue;}
        let rank=match item.status.as_str(){"viewed"=>3,"read"=>2,"delivered"=>1,_=>0};
        let (next,status)=match kind{proto::receipt_message::Type::Delivery=>(1,"delivered"),proto::receipt_message::Type::Read=>(2,"read"),proto::receipt_message::Type::Viewed=>(3,"viewed")};
        if next>rank{item.status=status.into();}
    }
}

async fn flush_delivery_receipts(api:&Api,store:&AccountState,state:&mut ChatState,account:&Account)->Result<(),&'static str>{
    // Persist the pending list with the ratchet before acknowledging ciphertext;
    // a reconnect can retry if the process stops before the receipt is sent.
    let pending=state.pending_delivery_receipts.clone();
    for (peer,timestamps) in pending {
        if timestamps.is_empty(){continue;}
        let content=proto::Content{content:Some(proto::content::Content::ReceiptMessage(proto::ReceiptMessage{
            r#type:Some(proto::receipt_message::Type::Delivery as i32),timestamp:timestamps.clone(),
        })),..Default::default()};
        let payload=crate::messages::pad(&content.encode_to_vec());
        if send_payload(api,store,state,account,&peer,None,payload,now()?,false).await.is_ok(){
            state.pending_delivery_receipts.remove(&peer);
            store.save_chat(state)?;
        }
    }
    Ok(())
}

fn decode_pointer(encoded: &str) -> Result<proto::AttachmentPointer, &'static str> {
    let data=STANDARD.decode(encoded).map_err(|_| "Invalid stored attachment")?;
    proto::AttachmentPointer::decode(data.as_slice()).map_err(|_| "Invalid stored attachment")
}
fn describe_data(data: proto::DataMessage) -> Option<(String,u64,Vec<String>)> {
    if data.attachments.is_empty() {
        let (body,time)=crate::messages::decode_data_text(data).ok()?;
        return Some((body,time,Vec::new()));
    }
    if data.group_v2.is_some() || data.flags.unwrap_or_default()!=0 || data.expire_timer.unwrap_or_default()!=0 || data.is_view_once.unwrap_or_default() {
        return None;
    }
    let timestamp=data.timestamp.filter(|time|*time>0)?;
    let wrappers:Vec<_>=data.attachments.iter().filter(|pointer|{
        pointer.content_type.as_deref().and_then(crate::attachments::kind).is_some()
            && pointer.size.is_some_and(|size|size>0 && size as usize<=crate::attachments::MAX_MEDIA)
            && pointer.key.as_ref().is_some_and(|key|key.len()==64)
            && pointer.digest.as_ref().is_some_and(|digest|digest.len()==32)
    }).take(8).collect();
    if wrappers.is_empty(){return None;}
    let label=wrappers.iter().filter_map(|a|a.content_type.as_deref().and_then(crate::attachments::kind)).collect::<Vec<_>>().join(", ");
    let body=data.body.filter(|value|!value.trim().is_empty()).map(|caption|format!("{label}: {caption}")).unwrap_or(label);
    let encoded=wrappers.into_iter().map(|p| STANDARD.encode(p.encode_to_vec())).collect();
    Some((body,timestamp,encoded))
}
fn content_attachments(payload:&[u8])->Vec<String> {
    let Ok(content)=proto::Content::decode(crate::messages::unpad(payload).unwrap_or_default()) else {return Vec::new();};
    match content.content {
        Some(proto::content::Content::DataMessage(data))=>describe_data(data).map(|(_,_,p)|p).unwrap_or_default(),
        Some(proto::content::Content::SyncMessage(sync))=>if let Some(proto::sync_message::Content::Sent(sent))=sync.content{
            sent.message.and_then(describe_data).map(|(_,_,p)|p).unwrap_or_default()
        }else{Vec::new()},
        _=>Vec::new(),
    }
}
fn decode_sent_sync(plaintext: &[u8]) -> Option<History> {
    let content = proto::Content::decode(crate::messages::unpad(plaintext).ok()?).ok()?;
    let proto::content::Content::SyncMessage(sync) = content.content? else {
        return None;
    };
    let proto::sync_message::Content::Sent(sent) = sync.content? else {
        return None;
    };
    let peer = service_id(
        sent.destination_service_id_binary.as_deref(),
        sent.destination_service_id.as_deref(),
    )?
    .service_id_string();
    let (body, time, attachments) = describe_data(sent.message?)?;
    let timestamp = sent.timestamp.filter(|timestamp| *timestamp == time)?;
    Some(History {
        peer,
        body,
        timestamp,
        outgoing: true,
        status: "sent".into(),
        attachments,
    })
}

fn sent_sync(peer: &str, body: &str, timestamp: u64) -> Result<Vec<u8>, &'static str> {
    if body.trim().is_empty() || body.len() > 2048 || timestamp == 0 {
        return Err("Invalid text message");
    }
    sent_sync_data(peer, proto::DataMessage{body:Some(body.to_owned()),timestamp:Some(timestamp),..Default::default()}, timestamp)
}

fn sent_sync_data(peer: &str, message: proto::DataMessage, timestamp:u64) -> Result<Vec<u8>, &'static str> {
    let destination=ServiceId::parse_from_service_id_string(peer).ok_or("Invalid synced recipient")?;
    let sent=proto::sync_message::Sent {destination_service_id_binary:Some(destination.service_id_binary()),timestamp:Some(timestamp),message:Some(message),..Default::default()};
    let mut rng = rand::rng();
    let padding_len = rng.random_range(1..=512);
    let mut padding = vec![0; padding_len];
    rng.fill(padding.as_mut_slice());
    let sync = proto::SyncMessage {
        content: Some(proto::sync_message::Content::Sent(sent)),
        padding: Some(padding),
        ..Default::default()
    };
    let content = proto::Content {
        content: Some(proto::content::Content::SyncMessage(sync)),
        ..Default::default()
    };
    Ok(crate::messages::pad(&content.encode_to_vec()))
}

fn call_notice(
    plaintext: &[u8],
    peer: &str,
    timestamp: Option<u64>,
    now: u64,
    device: DeviceId,
) -> Option<Value> {
    let content = proto::Content::decode(crate::messages::unpad(plaintext).ok()?).ok()?;
    let proto::content::Content::CallMessage(message) = content.content? else {
        return None;
    };
    if message
        .destination_device_id
        .is_some_and(|id| id != u32::from(device))
    {
        return None;
    }
    if let Some(offer) = message.offer {
        let id = offer.id?;
        let expires = timestamp?.saturating_add(60_000);
        if id == 0
            || expires <= now
            || expires > now.saturating_add(60_000)
            || offer.opaque.as_ref().is_none_or(Vec::is_empty)
        {
            return None;
        }
        return Some(
            json!({"event":"call","id":id.to_string(),"peer":peer,"state":"ringing",
            "video":offer.r#type() == proto::call_message::offer::Type::OfferVideoCall,"expires":expires}),
        );
    }
    let id = message
        .hangup
        .and_then(|hangup| hangup.id)
        .or_else(|| message.busy.and_then(|busy| busy.id))?;
    Some(json!({"event":"call","id":id.to_string(),"peer":peer,"state":"ended"}))
}

fn media_signal(
    plain: &[u8],
    peer: &str,
    local: DeviceId,
    remote: DeviceId,
    timestamp: Option<u64>,
    now: u64,
) -> Option<Value> {
    let content = proto::Content::decode(crate::messages::unpad(plain).ok()?).ok()?;
    let proto::content::Content::CallMessage(message) = content.content? else {
        return None;
    };
    if message
        .destination_device_id
        .is_some_and(|id| id != u32::from(local))
    {
        return None;
    }
    let mut event = json!({"event":"signaling","command":"receive","peer":peer,"senderDevice":u32::from(remote),"age":now.saturating_sub(timestamp.unwrap_or(now))/1000});
    let id = if let Some(offer) = message.offer {
        if event["age"].as_u64().unwrap_or_default() > 60 {
            return None;
        }
        event["kind"] = json!("offer");
        event["video"] = json!(offer.r#type() == proto::call_message::offer::Type::OfferVideoCall);
        event["opaque"] = json!(STANDARD.encode(offer.opaque?));
        offer.id?
    } else if let Some(answer) = message.answer {
        event["kind"] = json!("answer");
        event["opaque"] = json!(STANDARD.encode(answer.opaque?));
        answer.id?
    } else if !message.ice_update.is_empty() {
        let id = message.ice_update.first()?.id?;
        let mut candidates = Vec::new();
        for ice in message.ice_update {
            if ice.id != Some(id) {
                return None;
            }
            candidates.push(STANDARD.encode(ice.opaque?));
        }
        event["kind"] = json!("ice");
        event["candidates"] = json!(candidates);
        id
    } else if let Some(hangup) = message.hangup {
        event["kind"] = json!("hangup");
        event["hangupType"] = json!(hangup.r#type.unwrap_or_default());
        event["hangupDevice"] = json!(hangup.device_id);
        hangup.id?
    } else if let Some(busy) = message.busy {
        event["kind"] = json!("busy");
        busy.id?
    } else {
        return None;
    };
    if id == 0 {
        return None;
    }
    event["id"] = json!(id.to_string());
    Some(event)
}

fn media_message(value: &Value) -> Result<proto::CallMessage, &'static str> {
    let id = value["id"]
        .as_str()
        .and_then(|id| id.parse::<u64>().ok())
        .filter(|id| *id != 0)
        .ok_or("Invalid call ID")?;
    let mut message = proto::CallMessage {
        destination_device_id: value["destinationDevice"]
            .as_u64()
            .and_then(|id| u32::try_from(id).ok()),
        ..Default::default()
    };
    let opaque = || bytes(&value["opaque"]);
    match value["kind"].as_str() {
        Some("offer") => {
            message.offer = Some(proto::call_message::Offer {
                id: Some(id),
                r#type: Some(if value["video"].as_bool().unwrap_or(false) {
                    1
                } else {
                    0
                }),
                opaque: Some(opaque()?),
            })
        }
        Some("answer") => {
            message.answer = Some(proto::call_message::Answer {
                id: Some(id),
                opaque: Some(opaque()?),
            })
        }
        Some("ice") => {
            for candidate in value["candidates"]
                .as_array()
                .ok_or("Missing ICE candidates")?
            {
                message.ice_update.push(proto::call_message::IceUpdate {
                    id: Some(id),
                    opaque: Some(bytes(candidate)?),
                });
            }
            if message.ice_update.is_empty() {
                return Err("Missing ICE candidates");
            }
        }
        Some("hangup") => {
            message.hangup = Some(proto::call_message::Hangup {
                id: Some(id),
                r#type: value["hangupType"]
                    .as_i64()
                    .and_then(|kind| i32::try_from(kind).ok()),
                device_id: value["hangupDevice"]
                    .as_u64()
                    .and_then(|id| u32::try_from(id).ok()),
            })
        }
        Some("busy") => message.busy = Some(proto::call_message::Busy { id: Some(id) }),
        _ => return Err("Unsupported media signal"),
    }
    Ok(message)
}

async fn media_setup(socket: &ChatConnection, device: DeviceId) -> Result<Value, &'static str> {
    let request = libsignal_net::chat::Request {
        method: http::Method::GET,
        path: http::uri::PathAndQuery::from_static("/v2/calling/relays"),
        headers: http::HeaderMap::new(),
        body: None,
    };
    let response = socket
        .send(request, std::time::Duration::from_secs(15))
        .await
        .map_err(|_| "Could not get calling relays")?;
    if !response.status.is_success() {
        return Err("Signal rejected calling relay request");
    }
    let response: Value =
        serde_json::from_slice(response.body.as_deref().ok_or("Missing calling relays")?)
            .map_err(|_| "Invalid calling relays")?;
    let mut relays = Vec::new();
    for relay in response["relays"]
        .as_array()
        .ok_or("Missing calling relays")?
    {
        for (hostname, urls) in [
            (
                relay["hostname"].as_str().unwrap_or(""),
                &relay["urlsWithIps"],
            ),
            ("", &relay["urls"]),
        ] {
            if let Some(urls) = urls.as_array().filter(|urls| !urls.is_empty()) {
                relays.push(json!({"hostname":hostname,"urls":urls,"username":relay["username"],"password":relay["password"]}));
            }
        }
    }
    if relays.is_empty() {
        return Err("No Signal calling relays available");
    }
    Ok(
        json!({"event":"mediaSetup","command":"setup","device":u32::from(device),"hideIp":true,"relays":relays}),
    )
}

fn call_content(call: proto::CallMessage) -> Vec<u8> {
    let content = proto::Content {
        content: Some(proto::content::Content::CallMessage(call)),
        ..Default::default()
    };
    crate::messages::pad(&content.encode_to_vec())
}

async fn send(
    api: &Api,
    store: &AccountState,
    state: &mut ChatState,
    account: &Account,
    peer: &str,
    body: &str,
) -> Result<(), &'static str> {
    check_contact_timer(state,peer)?;
    let timestamp = now()?;
    let own = account.aci.service_id_string();
    // Note to Self is an encrypted sync message to our other linked devices.
    if ServiceId::parse_from_service_id_string(peer) == Some(ServiceId::from(account.aci)) {
        let payload = sent_sync(&own, body, timestamp)?;
        return send_payload(
            api,
            store,
            state,
            account,
            &own,
            Some(body),
            payload,
            timestamp,
            true,
        )
        .await;
    }
    let padded = crate::messages::encode_text(body, timestamp)?;
    let mut content = proto::Content::decode(crate::messages::unpad(&padded)?)
        .map_err(|_| "Invalid outgoing text")?;
    if let Some(proto::content::Content::DataMessage(data)) = &mut content.content {
        data.profile_key = Some(account.profile_key.to_vec());
    }
    let plaintext = crate::messages::pad(&content.encode_to_vec());
    send_payload(
        api,
        store,
        state,
        account,
        peer,
        Some(body),
        plaintext,
        timestamp,
        false,
    )
    .await
}

async fn send_attachment(api:&Api,store:&AccountState,state:&mut ChatState,account:&Account,peer:&str,content_type:&str,name:&str)->Result<(),&'static str>{
    check_contact_timer(state,peer)?;
    let label=crate::attachments::kind(content_type).ok_or("Unsupported attachment type")?;
    if ServiceId::parse_from_service_id_string(peer).is_none(){return Err("Invalid attachment recipient");}
    let plaintext=store.take_attachment(name,crate::attachments::MAX_MEDIA)?;
    let size=plaintext.len() as u32;
    let (ciphertext,key,digest)=crate::attachments::encrypt(&plaintext)?;
    let form=api.get_upload_form(ciphertext.len() as u64).await.map_err(|_| "Could not get Signal upload form")?;
    let (cdn,cdn_key)=crate::attachments::upload(form,ciphertext).await?;
    let timestamp=now()?;
    let pointer=proto::AttachmentPointer{
        attachment_identifier:Some(proto::attachment_pointer::AttachmentIdentifier::CdnKey(cdn_key)),
        cdn_number:Some(cdn),key:Some(key),digest:Some(digest),size:Some(size),content_type:Some(content_type.into()),
        upload_timestamp:Some(timestamp),..Default::default()
    };
    let own=account.aci.service_id_string();
    let message=proto::DataMessage{timestamp:Some(timestamp),attachments:vec![pointer],profile_key:Some(account.profile_key.to_vec()),..Default::default()};
    let sync=sent_sync_data(peer,message.clone(),timestamp)?;
    if peer==own {
        return send_payload(api,store,state,account,peer,Some(label),sync,timestamp,true).await;
    }
    let content=proto::Content{content:Some(proto::content::Content::DataMessage(message)),..Default::default()};
    send_payload(api,store,state,account,peer,Some(label),crate::messages::pad(&content.encode_to_vec()),timestamp,false).await?;
    if send_payload(api,store,state,account,&own,None,sync,timestamp,true).await.is_err(){
        emit(json!({"event":"error","message":"Attachment sent; phone history sync unavailable"}));
    }
    Ok(())
}

async fn send_payload(
    api: &Api,
    store: &AccountState,
    state: &mut ChatState,
    account: &Account,
    peer: &str,
    body: Option<&str>,
    plaintext: Vec<u8>,
    timestamp: u64,
    sync: bool,
) -> Result<(), &'static str> {
    if !sync&&state.blocked_peers.contains(peer){return Err("This Signal contact is blocked");}
    let destination =
        ServiceId::parse_from_service_id_string(peer).ok_or("Enter a valid Signal service ID")?;
    if (destination == ServiceId::from(account.aci)) != sync {
        return Err("Invalid message destination");
    }
    let peer = destination.service_id_string();
    let peer = peer.as_str();
    let local = ProtocolAddress::new(account.aci.service_id_string(), account.device);
    let mut candidate = state.clone();
    // Only fetch one-time prekeys for a new account/device list or after a mismatched-device response.
    let mut devices = candidate.aci.sessions.devices(peer);
    if sync {
        devices.retain(|device| *device != account.device);
    }
    let mut refresh = Vec::new();
    for attempt in 0..2 {
        if devices.is_empty() && attempt == 0 {
            let (_, bundles) = api
                .get_pre_keys(destination, DeviceSpecifier::AllDevices)
                .await
                .map_err(|_| "Signal could not find recipient keys")?;
            devices.clear();
            for bundle in bundles {
                let device = bundle.device_id().map_err(|_| "Invalid recipient device")?;
                if sync && device == account.device {
                    continue;
                }
                let remote = ProtocolAddress::new(peer.into(), device);
                let protocol = &mut candidate.aci;
                if sync {
                    let own = protocol
                        .identities
                        .get_identity_key_pair()
                        .await
                        .map_err(|_| "Invalid own identity")?;
                    if bundle
                        .identity_key()
                        .map_err(|_| "Invalid linked-device key")?
                        != own.identity_key()
                    {
                        return Err("Unexpected linked-device identity");
                    }
                }
                if protocol
                    .sessions
                    .load_session(&remote)
                    .await
                    .map_err(|_| "Invalid local session")?
                    .is_none()
                {
                    process_prekey_bundle(
                        &remote,
                        &local,
                        &mut protocol.sessions,
                        &mut protocol.identities,
                        &bundle,
                        SystemTime::now(),
                        &mut rand::rng(),
                    )
                    .await
                    .map_err(|_| "Recipient encryption identity changed or keys are invalid")?;
                }
                devices.push(device);
            }
        }
        for device in refresh.drain(..) {
            let (_, bundles) = api
                .get_pre_keys(destination, DeviceSpecifier::Specific(device))
                .await
                .map_err(|_| "Signal could not refresh recipient keys")?;
            let bundle = bundles
                .into_iter()
                .find(|bundle| bundle.device_id().ok() == Some(device))
                .ok_or("Missing recipient device keys")?;
            let remote = ProtocolAddress::new(peer.into(), device);
            let protocol = &mut candidate.aci;
            if sync {
                let own = protocol
                    .identities
                    .get_identity_key_pair()
                    .await
                    .map_err(|_| "Invalid own identity")?;
                if bundle
                    .identity_key()
                    .map_err(|_| "Invalid linked-device key")?
                    != own.identity_key()
                {
                    return Err("Unexpected linked-device identity");
                }
            }
            process_prekey_bundle(
                &remote,
                &local,
                &mut protocol.sessions,
                &mut protocol.identities,
                &bundle,
                SystemTime::now(),
                &mut rand::rng(),
            )
            .await
            .map_err(|_| "Recipient encryption identity changed or keys are invalid")?;
            if !devices.contains(&device) {
                devices.push(device);
            }
        }
        if devices.is_empty() {
            return Err("No recipient devices found");
        }
        let mut outgoing = Vec::new();
        for device in &devices {
            let remote = ProtocolAddress::new(peer.into(), *device);
            let protocol = &mut candidate.aci;
            let cipher = message_encrypt(
                &plaintext,
                &remote,
                &local,
                &mut protocol.sessions,
                &mut protocol.identities,
                SystemTime::now(),
                &mut rand::rng(),
            )
            .await
            .map_err(|_| "Could not encrypt message")?;
            let registration_id = protocol
                .sessions
                .load_session(&remote)
                .await
                .map_err(|_| "Invalid session")?
                .ok_or("Missing session")?
                .remote_registration_id()
                .map_err(|_| "Invalid recipient registration")?;
            outgoing.push(SingleOutboundMessage {
                device_id: *device,
                registration_id,
                contents: cipher,
            });
        }
        if let Some(body) = body.filter(|_| attempt == 0) {
            save_message(
                &mut candidate,
                History {
                    peer: peer.into(),
                    body: body.into(),
                    timestamp,
                    outgoing: true,
                    status: "sending".into(),
                    attachments: content_attachments(&plaintext),
                },
            );
        }
        // Never send ciphertext before durable ratchet state. A crash may leave status unknown, but cannot roll back keys.
        store.save_chat(&candidate)?;
        *state = candidate.clone();
        let result = if sync {
            api.send_sync_message(Timestamp::from_epoch_millis(timestamp), &outgoing, false)
                .await
                .map_err(|error| {
                    error.flat_map_other(|mismatch| {
                        RequestError::Other(UnsealedSendFailure::MismatchedDevices(mismatch))
                    })
                })
        } else {
            api.send_message(
                destination,
                Timestamp::from_epoch_millis(timestamp),
                &outgoing,
                false,
                true,
            )
            .await
        };
        match result {
            Ok(()) => {
                if let Some(last) = state.history.last_mut().filter(|_| body.is_some()) {
                    last.status = "sent".into();
                }
                store.save_chat(state)?;
                return Ok(());
            }
            Err(RequestError::Other(UnsealedSendFailure::MismatchedDevices(mismatch)))
                if attempt == 0 =>
            {
                candidate = state.clone();
                for device in mismatch.extra_devices {
                    devices.retain(|id| *id != device);
                    candidate
                        .aci
                        .sessions
                        .remove(&ProtocolAddress::new(peer.into(), device));
                }
                for device in mismatch
                    .missing_devices
                    .into_iter()
                    .chain(mismatch.stale_devices)
                {
                    if (!sync || device != account.device) && !refresh.contains(&device) {
                        refresh.push(device);
                    }
                }
                continue;
            }
            Err(_) => {
                if let Some(last) = state.history.last_mut().filter(|_| body.is_some()) {
                    last.status = "unknown".into();
                }
                store.save_chat(state)?;
                return Err("Message delivery could not be confirmed");
            }
        }
    }
    Err("Recipient device list changed; try again")
}

pub async fn run(store: &AccountState) -> Result<(), &'static str> {
    let _lock = store.lock_chat()?;
    let linked = store.load_linked()?;
    let account = account(&linked)?;
    let mut state = load(store, &linked).await?;
    state
        .contacts
        .insert(account.aci.service_id_string(), "Note to self".into());
    for entry in &mut state.history {
        if entry.status == "sending" {
            entry.status = "unknown".into();
        }
    }
    store.save_chat(&state)?;
    let (socket, mut events) = connection(&account).await?;
    let api = Auth(
        socket
            .shared_h2_connection()
            .ok_or("Signal gRPC connection unavailable")?,
    );
    refresh_keys(&api, store, &mut state).await?;
    let interval = std::time::Duration::from_secs(900);
    let mut key_refresh =
        tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
    let mut profile_refresh = tokio::time::interval(std::time::Duration::from_secs(30));
    let (tx, mut command) = mpsc::channel::<Value>(16);
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if line.len() > 262144 {
                continue;
            }
            if let Ok(value) = serde_json::from_str(&line) {
                if tx.blocking_send(value).is_err() {
                    break;
                }
            }
        }
    });
    emit(json!({"event":"connected","self":account.aci.service_id_string()}));
    history(&state);
    if state.read_receipts_enabled.is_none()||now()?.saturating_sub(state.contact_sync_requested)>24*60*60*1000 {
        let _=request_contacts(&api,store,&mut state,&account).await;
    }
    let mut receipts_tick=tokio::time::interval(std::time::Duration::from_secs(5));
    let mut contact_tick=tokio::time::interval(std::time::Duration::from_secs(60));
    let (contact_tx,mut contact_rx)=mpsc::channel(1);
    let mut contact_active=None;
    loop {
        tokio::select! {
            _=receipts_tick.tick()=>{
                let _=flush_delivery_receipts(&api,store,&mut state,&account).await;
            },
            _=contact_tick.tick()=>{launch_contact_download(&state,&mut contact_active,&contact_tx);},
            Some((encoded,result))=contact_rx.recv()=>{
                contact_active=None;
                if state.pending_contact_sync.as_deref()==Some(encoded.as_str()){
                    if let Ok(contacts)=result{
                        apply_contact_sync(store,&mut state,&account,contacts)?;
                        emit(json!({"event":"contactSync","state":"complete"}));history(&state);
                    }
                }
            },
            _=profile_refresh.tick()=>{
                if refresh_profiles(&api,store,&mut state).await{history(&state);}
            },
            _ = key_refresh.tick() => {
                if let Err(message)=refresh_keys(&api,store,&mut state).await { emit(json!({"event":"error","message":message})); }
            },
            event = events.recv() => match event {
                Some(ServerEvent::IncomingMessage{envelope,server_delivery_timestamp,send_ack,..}) => {
                    let mut candidate=state.clone();
                    match receive(&mut candidate,&account,&envelope,server_delivery_timestamp).await.and_then(|_|store.save_chat(&candidate)) {
                        Ok(()) => { state=candidate; let _=send_ack(http::StatusCode::OK); if let Some(signal)=state.call_signal.take(){emit(signal);} if let Some(notice)=state.call_notice.take(){emit(notice);} history(&state); launch_contact_download(&state,&mut contact_active,&contact_tx); }
                        Err(message) => { let _=send_ack(http::StatusCode::SERVICE_UNAVAILABLE); emit(json!({"event":"error","message":message})); break; }
                    }
                },
                Some(ServerEvent::Stopped(_))|None => { emit(json!({"event":"error","message":"Signal connection ended"})); break; },
                _ => {}
            },
            request=command.recv()=> match request {
                Some(request) if request["command"]=="send" => {
                    let result=match (request["peer"].as_str(),request["body"].as_str()) { (Some(peer),Some(body)) => send(&api,store,&mut state,&account,peer,body).await, _=>Err("Invalid message") };
                    match result {
                        Ok(()) => {
                            if let Some(item)=state.history.last().cloned().filter(|item|item.outgoing && item.peer!=account.aci.service_id_string()){
                                let sync=sent_sync(&item.peer,&item.body,item.timestamp)?;
                                let own=account.aci.service_id_string();
                                if send_payload(&api,store,&mut state,&account,&own,None,sync,item.timestamp,true).await.is_err(){
                                    emit(json!({"event":"error","message":"Message sent; phone history sync unavailable"}));
                                }
                            }
                        },
                        Err(message)=>emit(json!({"event":"error","message":message})),
                    }
                    history(&state);
                },
                Some(request) if request["command"]=="sendAttachment" => {
                    let result=match (request["peer"].as_str(),request["type"].as_str(),request["file"].as_str()){
                        (Some(peer),Some(kind),Some(file))=>send_attachment(&api,store,&mut state,&account,peer,kind,file).await,
                        _=>Err("Invalid attachment request"),
                    };
                    if let Err(message)=result{emit(json!({"event":"error","message":message}));}
                    history(&state);
                },
                Some(request) if request["command"]=="openAttachment" => {
                    let result=async{
                        let peer=request["peer"].as_str().ok_or("Missing attachment sender")?;
                        let time=request["timestamp"].as_u64().ok_or("Missing attachment timestamp")?;
                        let index=request["index"].as_u64().and_then(|i|usize::try_from(i).ok()).ok_or("Missing attachment index")?;
                        let item=state.history.iter().find(|item|item.peer==peer&&item.timestamp==time).ok_or("Attachment message missing")?;
                        let pointer=decode_pointer(item.attachments.get(index).ok_or("Attachment missing")?)?;
                        let kind=pointer.content_type.as_deref().ok_or("Missing attachment type")?;
                        let raw=crate::attachments::download(&pointer).await?;
                        let file=store.write_attachment(&raw)?;
                        emit(json!({"event":"attachment","file":file,"type":kind,"peer":peer,"timestamp":time,"index":index}));
                        Ok::<(),&'static str>(())
                    }.await;
                    if let Err(message)=result{emit(json!({"event":"error","message":message}));}
                },
                Some(request) if request["command"]=="syncContacts" => {
                    match request_contacts(&api,store,&mut state,&account).await {
                        Ok(())=>emit(json!({"event":"contactSync","state":"requested"})),
                        Err(message)=>emit(json!({"event":"error","message":message})),
                    }
                },
                Some(request) if request["command"]=="resolve" => {
                    if let Some(username)=request["username"].as_str().filter(|name|name.len()<=80){
                        match resolve_username(username).await {
                            Ok(aci) => {
                                let peer=aci.service_id_string();
                                state.contacts.retain(|id, name|id==&peer || !name.eq_ignore_ascii_case(username));
                                state.contacts.insert(peer.clone(),username.to_owned());
                                store.save_chat(&state)?;
                                emit(json!({"event":"resolved","peer":peer,"username":username}));
                                history(&state);
                            },
                            Err(message)=>emit(json!({"event":"error","message":message}))
                        }
                    }
                },
                Some(request) if request["command"]=="mediaSetup" => {
                    match media_setup(&socket,account.device).await{
                        Ok(value)=>emit(value),
                        Err(message)=>emit(json!({"event":"error","message":message})),
                    }
                },
                Some(request) if request["command"]=="signal" => {
                    let result=if let Some(peer)=request["peer"].as_str(){
                        match media_message(&request){Ok(message)=>send_payload(&api,store,&mut state,&account,peer,None,call_content(message),now()?,false).await,Err(error)=>Err(error)}
                    }else{Err("Missing call recipient")};
                    emit(json!({"event":"signalResult","command":"sent","id":request["id"],"ok":result.is_ok()}));
                    if let Err(message)=result{emit(json!({"event":"error","message":message}));}
                },
                Some(request) if request["command"]=="call" => {
                    if request["action"] == "decline" {
                        if let (Some(peer),Some(id)) = (request["peer"].as_str(),request["id"].as_str().and_then(|id|id.parse::<u64>().ok())) {
                            let payload = call_content(proto::CallMessage {hangup:Some(proto::call_message::Hangup{
                                id:Some(id),r#type:Some(proto::call_message::hangup::Type::HangupNormal as i32),device_id:None
                            }),..Default::default()});
                            match send_payload(&api,store,&mut state,&account,peer,None,payload,now()?,false).await {
                                Ok(()) => emit(json!({"event":"call","id":id.to_string(),"peer":peer,"state":"ended"})),
                                Err(message) => emit(json!({"event":"error","message":message})),
                            }
                        }
                    }
                },
                Some(request) if request["command"]=="history" => history(&state),
                Some(request) if request["command"]=="close" => break,
                None => break,
                _=>{}
            }
        }
    }
    socket.disconnect().await;
    Ok(())
}

// Synthetic accounts for on-device integration testing. No network transport or
// real credentials are used; the same protobuf, registration and ratchet code runs.
struct Demo {
    state: ChatState,
    account: Account,
    peer: Account,
    remote: ProtocolState,
}

async fn synthetic_account(id: [u8; 16]) -> Result<(Account, ProtocolState), &'static str> {
    synthetic_linked_device(id, IdentityKeyPair::generate(&mut rand::rng()), 2).await
}
async fn synthetic_linked_device(
    id: [u8; 16],
    identity: IdentityKeyPair,
    device: u8,
) -> Result<(Account, ProtocolState), &'static str> {
    let session = crate::provisioning::ProvisioningSession::new();
    let link = session.link_url("signaljibo-synthetic")?;
    let url = url::Url::parse(&link).map_err(|_| "Synthetic QR failed")?;
    let key = url
        .query_pairs()
        .find(|(k, _)| k == "pub_key")
        .ok_or("Synthetic key missing")?
        .1;
    let public: [u8; 33] = STANDARD
        .decode(key.as_bytes())
        .map_err(|_| "Invalid synthetic key")?
        .try_into()
        .map_err(|_| "Invalid synthetic key size")?;
    let message = proto::ProvisionMessage {
        aci_binary: Some(id.to_vec()),
        aci_identity_key_private: Some(identity.private_key().serialize()),
        profile_key: Some(vec![2; 32]),
        master_key: Some(vec![3; 32]),
        auth_credential_salt: Some(vec![4; 16]),
        provisioning_code: Some("synthetic".into()),
        ..Default::default()
    };
    let envelope = libsignal_provisioning::encrypt_provision_message(
        &mut rand::rng(),
        &public,
        &message.encode_to_vec(),
    )
    .map_err(|_| "Synthetic envelope failed")?;
    let prepared = crate::registration::PreparedRegistration::prepare(session.decrypt(&envelope)?)?;
    let device_id = prepared.validate_response(
        &serde_json::to_vec(
            &json!({"uuid":uuid::Uuid::from_bytes(id).to_string(),"deviceId":device}),
        )
        .map_err(|_| "Synthetic response failed")?,
    )?;
    let value = prepared.private_state(Some(device_id))?;
    let mut protocol = initialize_keys(&value["aciKeys"]).await?;
    generate_keys(&mut protocol).await?;
    Ok((account(&value)?, protocol))
}

async fn demo_bundle(
    state: &ProtocolState,
    device: DeviceId,
) -> Result<libsignal_protocol::PreKeyBundle, &'static str> {
    use libsignal_protocol::IdentityKeyStore;
    let identity = state
        .identities
        .get_identity_key_pair()
        .await
        .map_err(|_| "Synthetic identity failed")?;
    let pre_id = *state.prekeys.0.keys().next().ok_or("No synthetic prekey")?;
    let pre = state
        .prekeys
        .get_pre_key(pre_id.into())
        .await
        .map_err(|_| "Synthetic prekey failed")?;
    let signed = state
        .signed
        .first()
        .await
        .map_err(|_| "Synthetic signed prekey failed")?;
    let kid = *state
        .kyber
        .keys
        .keys()
        .find(|&&id| id != state.kyber.last_resort)
        .ok_or("No synthetic Kyber key")?;
    let pq = state
        .kyber
        .get_kyber_pre_key(kid.into())
        .await
        .map_err(|_| "Synthetic Kyber failed")?;
    libsignal_protocol::PreKeyBundle::new(
        state
            .identities
            .get_local_registration_id()
            .await
            .map_err(|_| "Synthetic registration failed")?,
        device,
        Some((
            pre.id().map_err(|_| "Synthetic prekey id failed")?,
            pre.public_key()
                .map_err(|_| "Synthetic public key failed")?,
        )),
        signed.id().map_err(|_| "Synthetic signed id failed")?,
        signed
            .public_key()
            .map_err(|_| "Synthetic signed key failed")?,
        signed
            .signature()
            .map_err(|_| "Synthetic signature failed")?,
        pq.id().map_err(|_| "Synthetic Kyber id failed")?,
        pq.public_key()
            .map_err(|_| "Synthetic Kyber public failed")?,
        pq.signature()
            .map_err(|_| "Synthetic Kyber signature failed")?,
        *identity.identity_key(),
    )
    .map_err(|_| "Synthetic bundle failed")
}
fn address(account: &Account) -> ProtocolAddress {
    ProtocolAddress::new(account.aci.service_id_string(), account.device)
}
async fn synthetic_send(
    state: &mut ProtocolState,
    from: &Account,
    to: &Account,
    body: &str,
    time: u64,
) -> Result<Vec<u8>, &'static str> {
    synthetic_payload(
        state,
        from,
        to,
        &crate::messages::encode_text(body, time)?,
        time,
    )
    .await
}
async fn synthetic_payload(
    state: &mut ProtocolState,
    from: &Account,
    to: &Account,
    plaintext: &[u8],
    time: u64,
) -> Result<Vec<u8>, &'static str> {
    let ciphertext = message_encrypt(
        plaintext,
        &address(to),
        &address(from),
        &mut state.sessions,
        &mut state.identities,
        SystemTime::now(),
        &mut rand::rng(),
    )
    .await
    .map_err(|_| "Synthetic encrypt failed")?;
    let kind = match ciphertext {
        CiphertextMessage::PreKeySignalMessage(_) => proto::envelope::Type::PrekeyMessage,
        _ => proto::envelope::Type::DoubleRatchet,
    };
    Ok(proto::Envelope {
        r#type: Some(kind as i32),
        source_service_id: Some(from.aci.service_id_string()),
        source_device_id: Some(u32::from(from.device)),
        destination_service_id: Some(to.aci.service_id_string()),
        content: Some(ciphertext.serialize().to_vec()),
        server_guid: Some(uuid::Uuid::from_bytes(rand::random()).to_string()),
        client_timestamp: Some(time),
        ..Default::default()
    }
    .encode_to_vec())
}
impl Demo {
    async fn new() -> Result<Self, &'static str> {
        let (account, mut aci) = synthetic_account([1; 16]).await?;
        let (peer, remote) = synthetic_account([2; 16]).await?;
        let bundle = demo_bundle(&remote, peer.device).await?;
        process_prekey_bundle(
            &address(&peer),
            &address(&account),
            &mut aci.sessions,
            &mut aci.identities,
            &bundle,
            SystemTime::now(),
            &mut rand::rng(),
        )
        .await
        .map_err(|_| "Synthetic session setup failed")?;
        let mut state = ChatState {
            aci,
            pni: None,
            history: Vec::new(),
            contacts: BTreeMap::new(),
            contact_sync_requested: 0,
            pending_contact_sync: None,
            contact_expiry: BTreeMap::new(),
            blocked_peers: BTreeSet::new(),
            read_receipts_enabled: None,
            profile_keys: BTreeMap::new(),
            profile_names: BTreeMap::new(),
            profile_attempts: BTreeMap::new(),
            seen: Vec::new(),
            pending_delivery_receipts: BTreeMap::new(),
            call_notice: None,
            call_signal: None,
        };
        save_message(
            &mut state,
            History {
                peer: peer.aci.service_id_string(),
                body: "Send me a message to test encryption.".into(),
                timestamp: now()?,
                outgoing: false,
                status: "synthetic".into(),
                attachments: Vec::new(),
            },
        );
        Ok(Self {
            state,
            account,
            peer,
            remote,
        })
    }
    async fn offer(&mut self) -> Result<Option<Value>, &'static str> {
        let time = now()?;
        let payload = call_content(proto::CallMessage {
            offer: Some(proto::call_message::Offer {
                id: Some(42),
                r#type: Some(proto::call_message::offer::Type::OfferVideoCall as i32),
                opaque: Some(vec![1, 2, 3]),
            }),
            ..Default::default()
        });
        let wire =
            synthetic_payload(&mut self.remote, &self.peer, &self.account, &payload, time).await;
        // Establish the reverse ratchet first when no test message has been sent.
        let wire = match wire {
            Ok(wire) => wire,
            Err(_) => {
                self.exchange("Test call setup").await?;
                synthetic_payload(&mut self.remote, &self.peer, &self.account, &payload, time)
                    .await?
            }
        };
        receive(
            &mut self.state,
            &self.account,
            &wire,
            Timestamp::from_epoch_millis(time),
        )
        .await?;
        Ok(self.state.call_notice.take())
    }
    async fn exchange(&mut self, body: &str) -> Result<(), &'static str> {
        let time = now()?;
        let wire =
            synthetic_send(&mut self.state.aci, &self.account, &self.peer, body, time).await?;
        let mut recipient = ChatState {
            aci: self.remote.clone(),
            pni: None,
            history: Vec::new(),
            contacts: BTreeMap::new(),
            contact_sync_requested: 0,
            pending_contact_sync: None,
            contact_expiry: BTreeMap::new(),
            blocked_peers: BTreeSet::new(),
            read_receipts_enabled: None,
            profile_keys: BTreeMap::new(),
            profile_names: BTreeMap::new(),
            profile_attempts: BTreeMap::new(),
            seen: Vec::new(),
            pending_delivery_receipts: BTreeMap::new(),
            call_notice: None,
            call_signal: None,
        };
        receive(
            &mut recipient,
            &self.peer,
            &wire,
            Timestamp::from_epoch_millis(time),
        )
        .await?;
        if recipient.history.last().is_none_or(|msg| msg.body != body) {
            return Err("Synthetic message did not arrive");
        }
        self.remote = recipient.aci;
        save_message(
            &mut self.state,
            History {
                peer: self.peer.aci.service_id_string(),
                body: body.into(),
                timestamp: time,
                outgoing: true,
                status: "sent".into(),
                attachments: Vec::new(),
            },
        );
        let reply = synthetic_send(
            &mut self.remote,
            &self.peer,
            &self.account,
            &format!("Received: {body}"),
            time + 1,
        )
        .await?;
        receive(
            &mut self.state,
            &self.account,
            &reply,
            Timestamp::from_epoch_millis(time + 1),
        )
        .await?;
        // The serialized state can be reopened without losing trust, ratchet or consumed prekeys.
        self.state = serde_json::from_slice(
            &serde_json::to_vec(&self.state).map_err(|_| "Synthetic state encode failed")?,
        )
        .map_err(|_| "Synthetic state restore failed")?;
        let count = self.state.history.len();
        receive(
            &mut self.state,
            &self.account,
            &reply,
            Timestamp::from_epoch_millis(time + 1),
        )
        .await?;
        if self.state.history.len() != count {
            return Err("Synthetic replay was accepted");
        }
        Ok(())
    }
}
pub async fn demo() -> Result<(), &'static str> {
    let mut demo = Demo::new().await?;
    emit(json!({"event":"connected","synthetic":true}));
    history(&demo.state);
    let (tx, mut rx) = mpsc::channel(8);
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if line.len() > 8192 {
                continue;
            }
            if let Ok(value) = serde_json::from_str::<Value>(&line) {
                if tx.blocking_send(value).is_err() {
                    break;
                }
            }
        }
    });
    while let Some(value) = rx.recv().await {
        if value["command"] == "close" {
            break;
        }
        if value["command"] == "send" {
            if let Some(body) = value["body"].as_str() {
                if let Err(message) = demo.exchange(body).await {
                    emit(json!({"event":"error","message":message}));
                }
            }
        }
        if value["command"] == "call" {
            if value["action"] == "test" {
                if let Some(notice) = demo.offer().await? {
                    emit(notice);
                }
            } else if ["accept", "decline"].contains(&value["action"].as_str().unwrap_or_default())
            {
                emit(
                    json!({"event":"call","id":"42","peer":demo.peer.aci.service_id_string(),"state":if value["action"]=="accept" {"test-accepted"} else {"ended"}}),
                );
            }
        }
        history(&demo.state);
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::STANDARD;
    use base64::Engine as _;
    #[tokio::test]
    async fn authenticated_grpc_message_reaches_synthetic_recipient() {
        use super::*;
        use libsignal_net::chat::fake::{BodyWithTrailers, FakeChatOptions};
        use libsignal_net_grpc::proto::chat::messages::{
            SendAuthenticatedSenderMessageRequest, SendMessageAuthenticatedSenderResponse,
            SendMessageType, send_message_authenticated_sender_response,
        };
        let mut demo = Demo::new().await.unwrap();
        let folder = tempfile::tempdir().unwrap();
        let store = AccountState::open(folder.path()).unwrap();
        let (socket, remote) = ChatConnection::new_fake(
            tokio::runtime::Handle::current(),
            Box::new(|_| {}),
            FakeChatOptions::default(),
        );
        let api = Auth(socket.shared_h2_connection().unwrap());
        let mut recipient = ChatState {
            aci: demo.remote.clone(),
            pni: None,
            history: Vec::new(),
            contacts: BTreeMap::new(),
            contact_sync_requested: 0,
            pending_contact_sync: None,
            contact_expiry: BTreeMap::new(),
            blocked_peers: BTreeSet::new(),
            read_receipts_enabled: None,
            profile_keys: BTreeMap::new(),
            profile_names: BTreeMap::new(),
            profile_attempts: BTreeMap::new(),
            seen: Vec::new(),
            pending_delivery_receipts: BTreeMap::new(),
            call_notice: None,
            call_signal: None,
        };
        let peer = demo.peer.aci.service_id_string();
        let respond = async {
            let mut grpc = remote.grpc().await;
            let (id, request) = grpc.receive_request().await.unwrap().unwrap();
            assert_eq!(
                request.uri().path(),
                "/org.signal.chat.messages.Messages/SendMessage"
            );
            let body = request.into_body();
            let framed = SendAuthenticatedSenderMessageRequest::decode(&body[5..]).unwrap();
            let bundle = framed.messages.unwrap();
            let encrypted = bundle.messages.get(&u32::from(demo.peer.device)).unwrap();
            let kind = match encrypted.r#type() {
                SendMessageType::PrekeyMessage => proto::envelope::Type::PrekeyMessage,
                SendMessageType::DoubleRatchet => proto::envelope::Type::DoubleRatchet,
                _ => panic!("unexpected message type"),
            };
            let envelope = proto::Envelope {
                r#type: Some(kind as i32),
                source_service_id: Some(demo.account.aci.service_id_string()),
                source_device_id: Some(u32::from(demo.account.device)),
                destination_service_id: Some(peer.clone()),
                content: Some(encrypted.payload.clone()),
                client_timestamp: Some(bundle.timestamp),
                server_guid: Some("synthetic-grpc".into()),
                ..Default::default()
            };
            receive(
                &mut recipient,
                &demo.peer,
                &envelope.encode_to_vec(),
                Timestamp::from_epoch_millis(bundle.timestamp),
            )
            .await
            .unwrap();
            let response = SendMessageAuthenticatedSenderResponse {
                response: Some(send_message_authenticated_sender_response::Response::Success(())),
            }
            .encode_to_vec();
            let mut data = vec![0];
            data.extend_from_slice(&(response.len() as u32).to_be_bytes());
            data.extend(response);
            let mut trailers = http::HeaderMap::new();
            trailers.insert("grpc-status", http::HeaderValue::from_static("0"));
            grpc.send_response(
                id,
                http::Response::builder()
                    .header("content-type", "application/grpc")
                    .body(BodyWithTrailers { data, trailers })
                    .unwrap(),
            )
            .unwrap();
        };
        let (sent, ()) = tokio::join!(
            send(
                &api,
                &store,
                &mut demo.state,
                &demo.account,
                &peer,
                "actual gRPC test"
            ),
            respond
        );
        sent.unwrap();
        assert_eq!(recipient.history.last().unwrap().body, "actual gRPC test");
        assert_eq!(demo.state.history.last().unwrap().status, "sent");
        socket.disconnect().await;
    }

    #[tokio::test]
    async fn note_to_self_reaches_a_second_linked_device() {
        use super::*;
        use libsignal_net::chat::fake::{BodyWithTrailers, FakeChatOptions};
        use libsignal_net_grpc::proto::chat::messages::{
            SendMessageAuthenticatedSenderResponse, SendMessageType, SendSyncMessageRequest,
            send_message_authenticated_sender_response,
        };
        let identity = IdentityKeyPair::generate(&mut rand::rng());
        let (sender, mut protocol) = synthetic_linked_device([1; 16], identity, 2).await.unwrap();
        let (recipient, remote) = synthetic_linked_device([1; 16], identity, 3).await.unwrap();
        let bundle = demo_bundle(&remote, recipient.device).await.unwrap();
        process_prekey_bundle(
            &address(&recipient),
            &address(&sender),
            &mut protocol.sessions,
            &mut protocol.identities,
            &bundle,
            SystemTime::now(),
            &mut rand::rng(),
        )
        .await
        .unwrap();
        let mut demo = Demo::new().await.unwrap();
        demo.state.aci = protocol;
        let mut receiving = demo.state.clone();
        receiving.aci = remote;
        let own = sender.aci.service_id_string();
        let folder = tempfile::tempdir().unwrap();
        let store = AccountState::open(folder.path()).unwrap();
        let (socket, server) = ChatConnection::new_fake(
            tokio::runtime::Handle::current(),
            Box::new(|_| {}),
            FakeChatOptions::default(),
        );
        let api = Auth(socket.shared_h2_connection().unwrap());
        let respond = async {
            let mut grpc = server.grpc().await;
            let (id, request) = grpc.receive_request().await.unwrap().unwrap();
            assert_eq!(
                request.uri().path(),
                "/org.signal.chat.messages.Messages/SendSyncMessage"
            );
            let message = SendSyncMessageRequest::decode(&request.into_body()[5..])
                .unwrap()
                .messages
                .unwrap();
            assert_eq!(message.messages.len(), 1);
            let encrypted = message.messages.get(&3).unwrap();
            assert_eq!(encrypted.r#type(), SendMessageType::PrekeyMessage);
            let envelope = proto::Envelope {
                r#type: Some(proto::envelope::Type::PrekeyMessage as i32),
                source_service_id: Some(own.clone()),
                source_device_id: Some(2),
                destination_service_id: Some(own.clone()),
                content: Some(encrypted.payload.clone()),
                client_timestamp: Some(message.timestamp),
                server_guid: Some("note-to-self".into()),
                ..Default::default()
            };
            receive(
                &mut receiving,
                &recipient,
                &envelope.encode_to_vec(),
                Timestamp::from_epoch_millis(message.timestamp),
            )
            .await
            .unwrap();
            let response = SendMessageAuthenticatedSenderResponse {
                response: Some(send_message_authenticated_sender_response::Response::Success(())),
            }
            .encode_to_vec();
            let mut data = vec![0];
            data.extend_from_slice(&(response.len() as u32).to_be_bytes());
            data.extend(response);
            let mut trailers = http::HeaderMap::new();
            trailers.insert("grpc-status", http::HeaderValue::from_static("0"));
            grpc.send_response(
                id,
                http::Response::builder()
                    .header("content-type", "application/grpc")
                    .body(BodyWithTrailers { data, trailers })
                    .unwrap(),
            )
            .unwrap();
        };
        let (result, ()) = tokio::join!(
            send(&api, &store, &mut demo.state, &sender, &own, "Robot note"),
            respond
        );
        result.unwrap();
        assert_eq!(receiving.history.last().unwrap().body, "Robot note");
        assert_eq!(demo.state.history.last().unwrap().status, "sent");
        socket.disconnect().await;
    }

    #[test]
    fn sent_sync_uses_the_original_recipient_and_timestamp() {
        let peer = "02020202-0202-0202-0202-020202020202";
        let content = super::sent_sync(peer, "Phone message", 12345).unwrap();
        let decoded = super::decode_sent_sync(&content).unwrap();
        assert_eq!(decoded.peer, peer);
        assert_eq!(decoded.body, "Phone message");
        assert_eq!(decoded.timestamp, 12345);
        assert!(decoded.outgoing);
    }

    #[test]
    fn blocked_sync_normalizes_legacy_and_current_aci_fields() {
        use super::*;
        let old="02020202-0202-0202-0202-020202020202";
        let modern="03030303-0303-0303-0303-030303030303";
        let blocked=proto::sync_message::Blocked{
            acis:vec![old.into(),"invalid".into()],
            blocked_acis:vec![proto::sync_message::blocked::BlockedAci{aci_binary:Some(vec![3;16]),timestamp:Some(1)}],
            ..Default::default()
        };
        assert_eq!(blocked_contacts(blocked),BTreeSet::from([old.into(),modern.into()]));
    }

    #[test]
    fn contact_sync_parser_handles_delimited_records_and_avatar_trailers() {
        use super::*;
        let first=proto::ContactDetails { aci:Some("02020202-0202-0202-0202-020202020202".into()),name:Some("First contact".into()),
            avatar:Some(proto::contact_details::Avatar{content_type:Some("image/png".into()),length:Some(3)}),
            expire_timer:Some(60),..Default::default()};
        let second=proto::ContactDetails { aci:Some("03030303-0303-0303-0303-030303030303".into()),name:Some("Second contact".into()),..Default::default()};
        let mut blob=Vec::new();
        first.encode_length_delimited(&mut blob).unwrap();
        blob.extend_from_slice(&[1,2,3]);
        second.encode_length_delimited(&mut blob).unwrap();
        let contacts=parse_contacts(&blob).unwrap();
        assert_eq!(contacts.len(),2);
        assert_eq!(contacts[0].1,"First contact");
        assert_eq!(contacts[0].2,Some(60));
        assert_eq!(contacts[1].1,"Second contact");
        blob.pop();
        assert!(parse_contacts(&blob).is_err());
    }

    #[tokio::test]
    async fn receipts_only_update_the_addressed_outgoing_message_and_do_not_regress() {
        use super::*;
        let mut demo=Demo::new().await.unwrap();
        let peer=demo.peer.aci.service_id_string();
        demo.state.read_receipts_enabled=Some(true);
        save_message(&mut demo.state,History{peer:peer.clone(),body:"receipt test".into(),timestamp:987,outgoing:true,status:"sent".into(),attachments:Vec::new()});
        apply_receipt(&mut demo.state,"another-contact",proto::receipt_message::Type::Delivery,&[987]);
        assert_eq!(demo.state.history.last().unwrap().status,"sent");
        apply_receipt(&mut demo.state,&peer,proto::receipt_message::Type::Read,&[987]);
        apply_receipt(&mut demo.state,&peer,proto::receipt_message::Type::Delivery,&[987]);
        assert_eq!(demo.state.history.last().unwrap().status,"read");
    }

    #[test]
    fn sent_attachment_sync_preserves_pointer_and_rejects_view_once() {
        use super::*;
        let peer = "02020202-0202-0202-0202-020202020202";
        let pointer = proto::AttachmentPointer {
            attachment_identifier: Some(proto::attachment_pointer::AttachmentIdentifier::CdnKey("fixture".into())),
            content_type: Some("image/jpeg".into()), size: Some(123), cdn_number: Some(3),
            key: Some(vec![8;64]), digest: Some(vec![9;32]), ..Default::default()
        };
        let mut message = proto::DataMessage{timestamp:Some(12345),attachments:vec![pointer.clone()],..Default::default()};
        let content = sent_sync_data(peer,message.clone(),12345).unwrap();
        let decoded = decode_sent_sync(&content).unwrap();
        assert_eq!(decoded.peer,peer);
        assert_eq!(decoded.body,"Photo");
        assert_eq!(decoded.timestamp,12345);
        assert_eq!(decode_pointer(&decoded.attachments[0]).unwrap(),pointer);
        message.is_view_once=Some(true);
        assert!(decode_sent_sync(&sent_sync_data(peer,message,12345).unwrap()).is_none());
    }

    #[tokio::test]
    async fn ringrtc_signal_preserves_call_id_device_and_opaque_data() {
        use super::*;
        let value = json!({"kind":"offer","id":"18446744073709551614","video":true,
            "destinationDevice":2,"opaque":STANDARD.encode([7,2,3,4])});
        let content = call_content(media_message(&value).unwrap());
        let local = DeviceId::new(2).unwrap();
        let source = DeviceId::new(3).unwrap();
        let decoded = media_signal(&content, "peer", local, source, Some(1000), 1000).unwrap();
        assert_eq!(decoded["id"], value["id"]);
        assert_eq!(decoded["opaque"], value["opaque"]);
        assert_eq!(decoded["senderDevice"], 3);
        assert_eq!(decoded["video"], true);
        assert!(media_signal(&content, "peer", source, source, Some(1000), 1000).is_none());
    }

    #[tokio::test]
    async fn refreshed_prekeys_keep_prior_messages_decryptable() {
        let mut demo = super::Demo::new().await.unwrap();
        let before_ec = demo.remote.prekeys.0.keys().copied().collect::<Vec<_>>();
        let before_kem = demo.remote.kyber.keys.keys().copied().collect::<Vec<_>>();
        let batch = super::generate_keys(&mut demo.remote).await.unwrap();
        assert!(batch.ec.iter().all(|id| !before_ec.contains(id)));
        assert!(batch.kem.iter().all(|id| !before_kem.contains(id)));
        demo.exchange("Sent to old prekeys").await.unwrap();
    }
    #[tokio::test]
    async fn encrypted_offer_wakes_the_call_surface() {
        let mut demo = super::Demo::new().await.unwrap();
        let notice = demo.offer().await.unwrap().unwrap();
        assert_eq!(notice["state"], "ringing");
        assert_eq!(notice["id"], "42");
        assert_eq!(notice["video"], true);
        let signal = demo.state.call_signal.take().unwrap();
        assert_eq!(signal["kind"], "offer");
        assert_eq!(
            STANDARD
                .decode(signal["remoteIdentity"].as_str().unwrap())
                .unwrap()
                .len(),
            33
        );
        assert_eq!(
            STANDARD
                .decode(signal["localIdentity"].as_str().unwrap())
                .unwrap()
                .len(),
            33
        );
    }
    #[tokio::test]
    async fn synthetic_registration_message_exchange_and_state_restore() {
        let mut demo = super::Demo::new().await.unwrap();
        demo.exchange("First text").await.unwrap();
        demo.exchange("After persistent state reload")
            .await
            .unwrap();
        assert_eq!(
            demo.state.history.last().unwrap().body,
            "Received: After persistent state reload"
        );
    }
}
