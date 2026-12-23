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
    Aci, CiphertextMessage, CiphertextMessageType, DeviceId, GenericSignedPreKey, IdentityKeyPair, KeyPair,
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
    sync::Arc,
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
    typing_indicators_enabled: Option<bool>,
    #[serde(skip)]
    typing_notice: Option<Value>,
    #[serde(default)]
    pinned_peers: BTreeSet<String>,
    #[serde(default)]
    archived_peers: BTreeSet<String>,
    #[serde(default)]
    groups: BTreeMap<String,crate::groups::GroupInfo>,
    #[serde(default)]
    pending_groups: Vec<PendingGroup>,
    #[serde(default)]
    pending_sender_envelopes: Vec<(String,u64)>,
    #[serde(skip)]
    sender_key_updated: bool,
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
#[derive(Clone,Serialize,Deserialize)]
struct PendingGroup {
    id:String,
    key:String,
    sender:String,
    outgoing:bool,
    revision:u32,
    payload:String,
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
    #[serde(default)]
    details: MessageDetails,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct MessageDetails {
    sender: Option<String>,
    quote: Option<String>,
    reactions: BTreeMap<String,String>,
    edited_at: Option<u64>,
    deleted: bool,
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
        typing_indicators_enabled: None,
        typing_notice: None,
        pinned_peers: BTreeSet::new(),
        archived_peers: BTreeSet::new(),
        groups: BTreeMap::new(),
        pending_groups: Vec::new(),
        pending_sender_envelopes: Vec::new(),
        sender_key_updated: false,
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
    names.extend(state.groups.iter().map(|(id,group)|(id.clone(),group.title.clone())));
    let messages: Vec<_> = state.history.iter().map(|item| json!({
        "peer":item.peer,"body":item.body,"timestamp":item.timestamp,"outgoing":item.outgoing,"status":item.status,
        "sender":item.details.sender.as_ref().and_then(|id|names.get(id).or(Some(id))),"quote":item.details.quote,"reactions":item.details.reactions.values().collect::<Vec<_>>(),
        "edited":item.details.edited_at.is_some(),"deleted":item.details.deleted,
        "attachments":item.attachments.iter().filter_map(|encoded| decode_pointer(encoded).ok())
            .map(|pointer| json!({"type":pointer.content_type,"size":pointer.size})).collect::<Vec<_>>()
    })).collect();
    let groups:BTreeMap<_,_>=state.groups.iter().map(|(id,group)|(id,json!({"members":group.members,"admins":group.admins,"pending":group.pending}))).collect();
    emit(json!({"groups":groups,"event":"history", "messages": messages,"contacts":names,"blocked":state.blocked_peers,"typingEnabled":state.typing_indicators_enabled==Some(true),"pinned":state.pinned_peers,"archived":state.archived_peers}));
}
fn save_message(state: &mut ChatState, item: History) {
    // Bound the local history and keep duplicate delivery records separate.
    // A new message returns an archived conversation to the main list.
    state.archived_peers.remove(&item.peer);
    state.history.push(item);
    if state.history.len() > 100 {
        state.history.remove(0);
    }
}
fn set_conversation(state:&mut ChatState,peer:&str,action:&str)->Result<(),&'static str>{
    if !state.history.iter().any(|item|item.peer==peer)&&!state.contacts.contains_key(peer)&&!state.profile_names.contains_key(peer)&&!state.groups.contains_key(peer){return Err("Unknown conversation");}
    match action{
        "pin"=>{state.archived_peers.remove(peer);state.pinned_peers.insert(peer.into());},
        "unpin"=>{state.pinned_peers.remove(peer);},
        "archive"=>{state.pinned_peers.remove(peer);state.archived_peers.insert(peer.into());},
        "unarchive"=>{state.archived_peers.remove(peer);},
        _=>return Err("Invalid conversation action"),
    }
    Ok(())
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
        if usmc.msg_type().map_err(|_| "Invalid sealed sender type")?==CiphertextMessageType::SenderKey{
            let peer=cert.sender_uuid().map_err(|_| "Invalid sealed sender")?.to_owned();
            let device=cert.sender_device_id().map_err(|_| "Invalid sender device")?;
            if peer==account.aci.service_id_string()&&device==account.device{return Err("Invalid self-sent group envelope");}
            let remote=ProtocolAddress::new(peer.clone(),device);
            let identity=libsignal_protocol::IdentityKey::new(cert.key().map_err(|_| "Invalid sender identity")?);
            protocol.identities.save_identity(&remote,&identity).await.map_err(|_| "Group sender identity changed")?;
            let plaintext=match libsignal_protocol::group_decrypt(usmc.contents().map_err(|_| "Missing sender-key ciphertext")?,&mut protocol.sender_keys,&remote).await{
                Ok(plaintext)=>plaintext,
                Err(libsignal_protocol::SignalProtocolError::NoSenderKeyState{..})=>{
                    // The distribution may arrive after the encrypted group message.
                    // Durably queue the ciphertext before acknowledging it.
                    let encoded=STANDARD.encode(envelope.encode_to_vec());
                    if encoded.len()>1024*1024{return Err("Group ciphertext exceeds pending message limit");}
                    if !state.pending_sender_envelopes.iter().any(|(item,_)|item==&encoded){
                        if state.pending_sender_envelopes.len()>=100{return Err("Group sender-key queue is full");}
                        state.pending_sender_envelopes.push((encoded,delivered.epoch_millis()));
                    }
                    return Ok(());
                }
                Err(_)=>return Err("Group ciphertext authentication failed")
            };
            (peer,device,plaintext)
        }else{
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
        }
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
    if let Ok(content)=proto::Content::decode(crate::messages::unpad(&plaintext).unwrap_or_default()){
        if let Some(distribution)=content.sender_key_distribution_message {
            let sender=ProtocolAddress::new(peer.clone(),remote_device);
            if let Ok(message)=libsignal_protocol::SenderKeyDistributionMessage::try_from(distribution.as_slice()){
                libsignal_protocol::process_sender_key_distribution_message(&sender,&message,&mut protocol.sender_keys)
                    .await.map_err(|_| "Could not store group sender key")?;
                state.sender_key_updated=true;
            }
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
            if let Some(notice)=group_ring_notice(state,account,&signal,now()?){state.call_notice=Some(notice);}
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
                if data.group_v2.is_some(){queue_group(state,&peer,false,data);}
                else if apply_data_modifier(state,&account.aci.service_id_string(),&peer,&peer,&data) { }
                else if let Some((body,timestamp,attachments,details)) = describe_data(data) {
                    save_message(state, History {peer:peer.clone(),body,timestamp,outgoing:false,status:"received".into(),attachments,details});
                    if envelope.r#type()==proto::envelope::Type::UnidentifiedSender && peer!=account.aci.service_id_string() {
                        let pending=state.pending_delivery_receipts.entry(peer.clone()).or_default();
                        if !pending.contains(&timestamp) && pending.len()<100 {pending.push(timestamp);}
                    }
                }
            }
            Some(proto::content::Content::EditMessage(edit)) => {
                apply_edit(state,&account.aci.service_id_string(),&peer,&peer,&edit);
            }
            Some(proto::content::Content::TypingMessage(typing)) => {
                if peer!=account.aci.service_id_string() && typing_allowed(state,&peer) {
                    state.typing_notice=typing_event(&peer,&typing,now()?);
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
                        if configuration.typing_indicators.is_some(){state.typing_indicators_enabled=configuration.typing_indicators;}
                    }
                    _=>{}
                }
            }
            _=>{}
        }
    }
    if peer == account.aci.service_id_string() && remote_device != account.device {
        if let Ok(content)=proto::Content::decode(crate::messages::unpad(&plaintext).unwrap_or_default()){
            if let Some(proto::content::Content::SyncMessage(sync))=content.content {
                if let Some(proto::sync_message::Content::Sent(sent))=sync.content.as_ref(){
                    if let Some(data)=sent.message.as_ref().filter(|data|data.group_v2.is_some()){
                        queue_group(state,&account.aci.service_id_string(),true,data.clone());
                    }
                    if let Some(destination)=service_id(sent.destination_service_id_binary.as_deref(),sent.destination_service_id.as_deref()){
                        let peer=destination.service_id_string();let own=account.aci.service_id_string();
                        if let Some(data)=sent.message.as_ref(){apply_data_modifier(state,&own,&peer,&own,data);}
                        if let Some(edit)=sent.edit_message.as_ref(){apply_edit(state,&own,&peer,&own,edit);}
                    }
                }
                for read in sync.read {
                    if let (Some(sender),Some(timestamp))=(service_id(read.sender_aci_binary.as_deref(),read.sender_aci.as_deref()),read.timestamp) {
                        for item in &mut state.history {
                            if !item.outgoing&&item.peer==sender.service_id_string()&&item.timestamp==timestamp&&item.status=="received" {item.status="read-local".into();}
                        }
                    }
                }
            }
        }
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

async fn retry_sender_envelopes(state:&mut ChatState,account:&Account,store:&AccountState)->Result<(),&'static str>{
    if !state.sender_key_updated{return Ok(());}
    state.sender_key_updated=false;
    let pending=std::mem::take(&mut state.pending_sender_envelopes);
    for (encoded,time) in pending{
        let Ok(raw)=STANDARD.decode(&encoded)else{continue;};
        let mut candidate=state.clone();
        if receive(&mut candidate,account,&raw,Timestamp::from_epoch_millis(time)).await.is_ok(){
            *state=candidate;
        }else{
            state.pending_sender_envelopes.push((encoded,time));
        }
    }
    store.save_chat(state)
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
fn queue_group(state:&mut ChatState,sender:&str,outgoing:bool,mut data:proto::DataMessage){
    let Some(group)=data.group_v2.as_ref()else{return;};
    let Some(key)=group.master_key.as_deref()else{return;};
    let Ok(id)=crate::groups::identifier(key)else{return;};
    let revision=group.revision.unwrap_or(0);
    let key=STANDARD.encode(key);
    // Never persist view-once or expiring plaintext pending group membership checks.
    if data.is_view_once.unwrap_or(false)||data.expire_timer.unwrap_or_default()>0{
        data.body=None;data.attachments.clear();data.quote=None;data.reaction=None;data.delete=None;
    }
    let payload=STANDARD.encode(data.encode_to_vec());
    if state.pending_groups.iter().any(|item|item.id==id&&item.sender==sender&&item.payload==payload){return;}
    if state.pending_groups.len()>=100{state.pending_groups.remove(0);}
    state.pending_groups.push(PendingGroup{id,key,sender:sender.into(),outgoing,revision,payload});
}
fn apply_group_messages(state:&mut ChatState,id:&str,info:crate::groups::GroupInfo,own:&str){
    let pending=std::mem::take(&mut state.pending_groups);
    for item in pending{
        if item.id!=id{state.pending_groups.push(item);continue;}
        if info.terminated||!info.members.contains(own){continue;}
        if item.revision>info.revision{state.pending_groups.push(item);continue;}
        if !info.members.contains(&item.sender)||info.timer>0||state.blocked_peers.contains(&item.sender){continue;}
        let Ok(raw)=STANDARD.decode(&item.payload)else{continue;};
        let Ok(mut data)=proto::DataMessage::decode(raw.as_slice())else{continue;};
        data.group_v2=None;
        if let Some((body,timestamp,attachments,mut details))=describe_data(data){
            if state.history.iter().any(|old|old.peer==id&&old.timestamp==timestamp&&old.outgoing==item.outgoing){continue;}
            details.sender=Some(item.sender);
            save_message(state,History{peer:id.into(),body,timestamp,outgoing:item.outgoing,status:if item.outgoing{"sent".into()}else{"received".into()},attachments,details});
        }
    }
    state.groups.insert(id.into(),info);
}
type GroupFetchResult=(String,Result<crate::groups::GroupInfo,&'static str>);
fn launch_group_fetch(state:&ChatState,active:&mut bool,socket:&Arc<ChatConnection>,account:&Account,tx:&mpsc::Sender<GroupFetchResult>){
    if *active{return;}
    let Some(pending)=state.pending_groups.first()else{return;};
    let Some(pni)=account.pni else{return;};
    let Ok(key)=STANDARD.decode(&pending.key)else{return;};
    let id=pending.id.clone();let aci=account.aci;let socket=Arc::clone(socket);let tx=tx.clone();
    *active=true;
    tokio::spawn(async move{
        let result=crate::groups::fetch_visible(&socket,aci,pni,&key).await;
        let _=tx.send((id,result)).await;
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

fn typing_allowed(state:&ChatState,peer:&str)->bool {
    state.typing_indicators_enabled==Some(true) && !state.blocked_peers.contains(peer) &&
        Aci::parse_from_service_id_string(peer).is_some() && state.history.iter().any(|item|item.peer==peer)
}
fn typing_event(peer:&str,typing:&proto::TypingMessage,now:u64)->Option<Value>{
    if typing.group_id.is_some(){return None;}
    let timestamp=typing.timestamp?;
    if timestamp.abs_diff(now)>15000{return None;}
    let action=proto::typing_message::Action::try_from(typing.action?).ok()?;
    Some(json!({"event":"typing","peer":peer,"started":action==proto::typing_message::Action::Started,"expires":now+15000}))
}
async fn send_typing(api:&Api,store:&AccountState,state:&mut ChatState,account:&Account,peer:&str,started:bool)->Result<(),&'static str>{
    if peer==account.aci.service_id_string()||!typing_allowed(state,peer){return Ok(());}
    let timestamp=now()?;
    let action=if started{proto::typing_message::Action::Started}else{proto::typing_message::Action::Stopped};
    let content=proto::Content{content:Some(proto::content::Content::TypingMessage(proto::TypingMessage{
        timestamp:Some(timestamp),action:Some(action as i32),group_id:None
    })),..Default::default()};
    send_payload(api,store,state,account,peer,None,crate::messages::pad(&content.encode_to_vec()),timestamp,false).await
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

async fn mark_read(api:&Api,store:&AccountState,state:&mut ChatState,account:&Account,peer:&str)->Result<(),&'static str>{
    if state.blocked_peers.contains(peer){return Ok(());}
    let aci=Aci::parse_from_service_id_string(peer).ok_or("Invalid conversation")?;
    let own=account.aci.service_id_string();
    if peer==own{return Ok(());}
    let timestamps:Vec<_>=state.history.iter().filter(|item|!item.outgoing&&item.peer==peer&&item.status=="received").map(|item|item.timestamp).collect();
    if timestamps.is_empty(){return Ok(());}
    if state.read_receipts_enabled==Some(true){
        let receipt=proto::Content{content:Some(proto::content::Content::ReceiptMessage(proto::ReceiptMessage{r#type:Some(proto::receipt_message::Type::Read as i32),timestamp:timestamps.clone()})),..Default::default()};
        let payload=crate::messages::pad(&receipt.encode_to_vec());
        send_payload(api,store,state,account,peer,None,payload,now()?,false).await?;
    }
    // A read sync shares only the sender/timestamp with our own linked devices.
    let mut padding=vec![0;rand::rng().random_range(1..=512)];
    rand::rng().fill(padding.as_mut_slice());
    let read=timestamps.iter().map(|time|proto::sync_message::Read{sender_aci_binary:Some(aci.service_id_binary()),timestamp:Some(*time),..Default::default()}).collect();
    let sync=proto::Content{content:Some(proto::content::Content::SyncMessage(proto::SyncMessage{read,padding:Some(padding),..Default::default()})),..Default::default()};
    send_payload(api,store,state,account,&own,None,crate::messages::pad(&sync.encode_to_vec()),now()?,true).await?;
    for item in &mut state.history {
        if !item.outgoing&&item.peer==peer&&timestamps.contains(&item.timestamp){item.status="read-local".into();}
    }
    store.save_chat(state)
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
const EDIT_WINDOW_MS:u64=24*60*60*1000;

fn message_details(data:&proto::DataMessage)->MessageDetails {
    let quote=data.quote.as_ref().and_then(|quote|quote.text.as_ref()).map(|text|text.chars().take(160).collect());
    MessageDetails{quote,..Default::default()}
}

fn apply_data_modifier(state:&mut ChatState,own:&str,peer:&str,actor:&str,data:&proto::DataMessage)->bool{
    if data.reaction.is_none()&&data.delete.is_none(){return false;}
    if data.group_v2.is_some()||data.is_view_once.unwrap_or(false)||data.expire_timer.unwrap_or(0)>0{return true;}
    if let Some(reaction)=&data.reaction {
        if let (Some(author),Some(timestamp),Some(emoji))=(service_id(reaction.target_author_aci_binary.as_deref(),reaction.target_author_aci.as_deref()),reaction.target_sent_timestamp,reaction.emoji.as_deref()) {
            let author=author.service_id_string();
            if author!=own&&author!=peer{return true;}
            if let Some(item)=state.history.iter_mut().find(|item|item.peer==peer&&item.timestamp==timestamp&&item.outgoing==(author==own)&&!item.details.deleted){
                if reaction.remove.unwrap_or(false){item.details.reactions.remove(actor);}
                else if !emoji.is_empty()&&emoji.len()<=64{item.details.reactions.insert(actor.into(),emoji.into());}
            }
        }
    }
    if let Some(delete)=&data.delete {
        if let (Some(target),Some(time))=(delete.target_sent_timestamp,data.timestamp){
            if time>=target&&time-target<=EDIT_WINDOW_MS {
                if let Some(item)=state.history.iter_mut().find(|item|item.peer==peer&&item.timestamp==target&&item.outgoing==(actor==own)){
                    item.body="Message deleted".into();item.attachments.clear();item.details=MessageDetails{deleted:true,..Default::default()};
                }
            }
        }
    }
    true
}

fn apply_edit(state:&mut ChatState,own:&str,peer:&str,actor:&str,edit:&proto::EditMessage){
    let (Some(target),Some(data))=(edit.target_sent_timestamp,edit.data_message.as_ref())else{return;};
    let Some(timestamp)=data.timestamp else{return;};
    if timestamp<target||timestamp-target>EDIT_WINDOW_MS||data.group_v2.is_some()||data.is_view_once.unwrap_or(false)||data.expire_timer.unwrap_or_default()!=0||!data.attachments.is_empty(){return;}
    let Some(body)=data.body.as_ref().filter(|body|!body.trim().is_empty()&&body.len()<=2048)else{return;};
    if let Some(item)=state.history.iter_mut().find(|item|item.peer==peer&&item.timestamp==target&&item.outgoing==(actor==own)&&!item.details.deleted&&item.attachments.is_empty()){
        if item.details.edited_at.is_none_or(|old|timestamp>old){
            item.body=body.clone();item.details.edited_at=Some(timestamp);
        }
    }
}

fn describe_data(data: proto::DataMessage) -> Option<(String,u64,Vec<String>,MessageDetails)> {
    if data.reaction.is_some()||data.delete.is_some(){return None;}
    let details=message_details(&data);
    if data.attachments.is_empty() {
        let (body,time)=crate::messages::decode_data_text(data).ok()?;
        return Some((body,time,Vec::new(),details));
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
    let label=wrappers.iter().filter_map(|a|{if a.content_type.as_deref().is_some_and(|kind|kind.starts_with("audio/"))&&a.flags.unwrap_or_default()&proto::attachment_pointer::Flags::VoiceMessage as u32!=0{Some("Voice message")}else{a.content_type.as_deref().and_then(crate::attachments::kind)}}).collect::<Vec<_>>().join(", ");
    let body=data.body.filter(|value|!value.trim().is_empty()).map(|caption|format!("{label}: {caption}")).unwrap_or(label);
    let encoded=wrappers.into_iter().map(|p| STANDARD.encode(p.encode_to_vec())).collect();
    Some((body,timestamp,encoded,details))
}
fn outgoing_details(payload:&[u8])->(Vec<String>,MessageDetails) {
    let Ok(content)=proto::Content::decode(crate::messages::unpad(payload).unwrap_or_default()) else {return Default::default();};
    match content.content {
        Some(proto::content::Content::DataMessage(data))=>describe_data(data).map(|(_,_,p,d)|(p,d)).unwrap_or_default(),
        Some(proto::content::Content::SyncMessage(sync))=>if let Some(proto::sync_message::Content::Sent(sent))=sync.content{
            sent.message.and_then(describe_data).map(|(_,_,p,d)|(p,d)).unwrap_or_default()
        }else{Default::default()},
        _=>Default::default(),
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
    let (body, time, attachments, details) = describe_data(sent.message?)?;
    let timestamp = sent.timestamp.filter(|timestamp| *timestamp == time)?;
    Some(History {
        peer,
        body,
        timestamp,
        outgoing: true,
        status: "sent".into(),
        attachments,
        details,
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
    Ok(encode_sent_sync(sent))
}
fn encode_sent_sync(sent:proto::sync_message::Sent)->Vec<u8>{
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
    crate::messages::pad(&content.encode_to_vec())
}

// RingRTC signaling.proto CallMessage ring fields. Decode only the ring metadata;
// device-to-device media signaling remains opaque to the chat process.
#[derive(Clone,prost::Message)]
struct GroupRingMessage {
    #[prost(message,optional,tag="2")]
    intention:Option<GroupRingFields>,
    #[prost(message,optional,tag="3")]
    response:Option<GroupRingFields>,
}
#[derive(Clone,prost::Message)]
struct GroupRingFields {
    #[prost(bytes="vec",optional,tag="1")]
    group_id:Option<Vec<u8>>,
    #[prost(int32,optional,tag="2")]
    kind:Option<i32>,
    #[prost(sfixed64,optional,tag="3")]
    ring_id:Option<i64>,
}
fn group_ring_notice(state:&ChatState,account:&Account,signal:&Value,time:u64)->Option<Value>{
    if signal["kind"]!="groupOpaque"||signal["age"].as_u64()? >=60{return None;}
    let source=signal["peer"].as_str()?;
    let ring=GroupRingMessage::decode(STANDARD.decode(signal["opaque"].as_str()?).ok()?.as_slice()).ok()?;
    let (fields,response)=match (ring.intention,ring.response){(Some(fields),None)=>(fields,false),(None,Some(fields))=>(fields,true),_=>return None};
    let id=format!("group:{}",STANDARD.encode(fields.group_id?));
    let group=state.groups.get(&id)?;
    if group.terminated||!group.members.contains(source){return None;}
    let ring_id=fields.ring_id?;let kind=fields.kind?;
    if response&&source!=account.aci.service_id_string(){return None;}
    let ringing=!response&&kind==0&&source!=account.aci.service_id_string();
    if !ringing&&!(response&&matches!(kind,1|2|3)||!response&&kind==1){return None;}
    let expires=time.saturating_add((60-signal["age"].as_u64()?)*1000);
    Some(json!({"event":"call","id":ring_id.to_string(),"peer":id,"group":true,"sender":source,"state":if ringing{"ringing"}else{"ended"},"video":false,"expires":expires,"signal":signal}))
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
    if let Some(opaque)=message.opaque.as_ref(){
        let aci=Aci::parse_from_service_id_string(peer)?;
        event["kind"]=json!("groupOpaque");event["opaque"]=json!(STANDARD.encode(opaque.data.as_ref()?));event["sender"]=json!(STANDARD.encode(aci.service_id_binary()));return Some(event);
    }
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
    if value["kind"]=="groupOpaque"{
        let data=STANDARD.decode(value["opaque"].as_str().ok_or("Missing group call message")?).map_err(|_|"Invalid group call message")?;
        if data.is_empty()||data.len()>65536{return Err("Invalid group call message");}
        return Ok(proto::CallMessage{opaque:Some(proto::call_message::Opaque{data:Some(data),urgency:Some(1)}),..Default::default()});
    }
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

async fn group_for_send(socket:&ChatConnection,state:&ChatState,account:&Account,id:&str)->Result<(Vec<u8>,crate::groups::GroupInfo),&'static str>{
    let old=state.groups.get(id).ok_or("Group membership is unavailable")?;
    let key=STANDARD.decode(&old.master_key).map_err(|_|"Invalid group key")?;
    let pni=account.pni.ok_or("Group credentials are unavailable")?;
    let info=crate::groups::fetch(socket,account.aci,pni,&key).await?;
    if crate::groups::identifier(&key)?!=id{return Err("Group identifier mismatch");}
    let own=account.aci.service_id_string();
    if info.terminated||!info.members.contains(&own)||info.timer>0||info.announcements_only&&!info.admins.contains(&own){return Err("This group does not allow sending this message on Jibo");}
    Ok((key,info))
}
async fn send_group(socket:&ChatConnection,api:&Api,store:&AccountState,state:&mut ChatState,account:&Account,id:&str,body:&str)->Result<(),&'static str>{
    if body.trim().is_empty()||body.len()>2048{return Err("Invalid group text");}
    let data=proto::DataMessage{body:Some(body.into()),timestamp:Some(now()?),profile_key:Some(account.profile_key.to_vec()),..Default::default()};
    send_group_data(socket,api,store,state,account,id,body,data).await
}
async fn send_group_data(socket:&ChatConnection,api:&Api,store:&AccountState,state:&mut ChatState,account:&Account,id:&str,body:&str,mut data:proto::DataMessage)->Result<(),&'static str>{
    let (key,info)=group_for_send(socket,state,account,id).await?;
    let own=account.aci.service_id_string();let timestamp=data.timestamp.ok_or("Missing group message timestamp")?;
    data.group_v2=Some(proto::GroupContextV2{master_key:Some(key),revision:Some(info.revision),group_change:None});
    let recipients:Vec<_>=info.members.iter().filter(|peer|*peer!=&own&&!state.blocked_peers.contains(*peer)).cloned().collect();
    let mut failed=recipients.len()+1!=info.members.len();
    state.groups.insert(id.into(),info);
    save_message(state,History{peer:id.into(),body:body.into(),timestamp,outgoing:true,status:"sending".into(),attachments:data.attachments.iter().map(|pointer|STANDARD.encode(pointer.encode_to_vec())).collect(),details:MessageDetails{sender:Some(own.clone()),..Default::default()}});
    store.save_chat(state)?;
    let payload=crate::messages::pad(&proto::Content{content:Some(proto::content::Content::DataMessage(data.clone())),..Default::default()}.encode_to_vec());
    // Signal's normal pairwise encryption is also used for group messages
    // when sender-key distribution cannot be used. Each recipient's devices
    // receive the authenticated GroupContextV2 with the exact group revision.
    for peer in recipients{
        if send_payload(api,store,state,account,&peer,None,payload.clone(),timestamp,false).await.is_err(){failed=true;}
    }
    let sync=encode_sent_sync(proto::sync_message::Sent{timestamp:Some(timestamp),message:Some(data),..Default::default()});
    if send_payload(api,store,state,account,&own,None,sync,timestamp,true).await.is_err(){failed=true;}
    if let Some(item)=state.history.iter_mut().find(|item|item.peer==id&&item.timestamp==timestamp&&item.outgoing){
        item.status=if failed{"unknown".into()}else{"sent".into()};
    }
    store.save_chat(state)?;
    if failed{Err("Group message delivery could not be confirmed for every member")}else{Ok(())}
}

async fn send_message_action(api:&Api,store:&AccountState,state:&mut ChatState,account:&Account,request:&Value)->Result<(),&'static str>{
    let peer=request["peer"].as_str().ok_or("Missing conversation")?;
    check_contact_timer(state,peer)?;
    let target=request["timestamp"].as_u64().ok_or("Missing message timestamp")?;
    let outgoing=request["outgoing"].as_bool().ok_or("Missing message direction")?;
    let original=state.history.iter().find(|item|item.peer==peer&&item.timestamp==target&&item.outgoing==outgoing&&!item.details.deleted)
        .cloned().ok_or("Message is unavailable")?;
    let destination=ServiceId::parse_from_service_id_string(peer).ok_or("Invalid conversation")?;
    let own=account.aci.service_id_string();
    let author=if outgoing{ServiceId::from(account.aci)}else{destination};
    let timestamp=now()?;
    let action=request["action"].as_str().ok_or("Missing message action")?;
    let body=request["body"].as_str().filter(|body|!body.trim().is_empty()&&body.len()<=2048);
    let mut data=proto::DataMessage{timestamp:Some(timestamp),profile_key:Some(account.profile_key.to_vec()),..Default::default()};
    let mut edit=None;
    let mut history_body=None;
    match action {
        "reply"=>{
            let body=body.ok_or("Invalid reply")?;
            data.body=Some(body.into());history_body=Some(body);
            let quoted=original.attachments.iter().filter_map(|encoded|decode_pointer(encoded).ok()).map(|pointer|proto::data_message::quote::QuotedAttachment{
                content_type:pointer.content_type,file_name:pointer.file_name,thumbnail:None,
            }).collect();
            data.quote=Some(proto::data_message::Quote{id:Some(target),author_aci_binary:Some(author.service_id_binary()),text:Some(original.body.chars().take(512).collect()),attachments:quoted,..Default::default()});
        },
        "reaction"=>{
            let emoji=request["emoji"].as_str().filter(|value|matches!(*value,"❤️"|"👍"|"👎"|"😂"|"😮"|"😢"|"😡")).ok_or("Unsupported reaction")?;
            let remove=original.details.reactions.get(&own).is_some_and(|old|old==emoji);
            data.reaction=Some(proto::data_message::Reaction{emoji:Some(emoji.into()),remove:Some(remove),target_author_aci_binary:Some(author.service_id_binary()),target_sent_timestamp:Some(target),..Default::default()});
        },
        "edit"=>{
            if !outgoing||!original.attachments.is_empty()||timestamp.saturating_sub(target)>EDIT_WINDOW_MS{return Err("Only recent sent text can be edited");}
            data.body=Some(body.ok_or("Invalid edited message")?.into());
            edit=Some(proto::EditMessage{target_sent_timestamp:Some(target),data_message:Some(data.clone())});
        },
        "delete"=>{
            if !outgoing||timestamp.saturating_sub(target)>EDIT_WINDOW_MS{return Err("Only recent sent messages can be deleted for everyone");}
            data.delete=Some(proto::data_message::Delete{target_sent_timestamp:Some(target)});
        },
        _=>return Err("Unsupported message action"),
    }
    let sync=if let Some(edit)=edit.clone(){
        encode_sent_sync(proto::sync_message::Sent{destination_service_id_binary:Some(destination.service_id_binary()),timestamp:Some(timestamp),edit_message:Some(edit),..Default::default()})
    }else{sent_sync_data(peer,data.clone(),timestamp)?};
    if peer==own{
        send_payload(api,store,state,account,peer,history_body,sync,timestamp,true).await?;
    }else{
        let content=proto::Content{content:Some(match edit.clone(){Some(edit)=>proto::content::Content::EditMessage(edit),None=>proto::content::Content::DataMessage(data.clone())}),..Default::default()};
        send_payload(api,store,state,account,peer,history_body,crate::messages::pad(&content.encode_to_vec()),timestamp,false).await?;
        if send_payload(api,store,state,account,&own,None,sync,timestamp,true).await.is_err(){
            emit(json!({"event":"error","message":"Message action sent; phone history sync unavailable"}));
        }
    }
    if let Some(edit)=edit{apply_edit(state,&own,peer,&own,&edit);}
    else{apply_data_modifier(state,&own,peer,&own,&data);}
    store.save_chat(state)
}

async fn send_attachment(socket:&ChatConnection,api:&Api,store:&AccountState,state:&mut ChatState,account:&Account,peer:&str,content_type:&str,name:&str,duration:Option<f64>)->Result<(),&'static str>{
    check_contact_timer(state,peer)?;
    let label=crate::attachments::kind(content_type).ok_or("Unsupported attachment type")?;
    if peer.starts_with("group:"){group_for_send(socket,state,account,peer).await?;}else if ServiceId::parse_from_service_id_string(peer).is_none(){return Err("Invalid attachment recipient");}
    let plaintext=store.take_attachment(name,crate::attachments::MAX_MEDIA)?;
    let size=plaintext.len() as u32;
    let (ciphertext,key,digest)=crate::attachments::encrypt(&plaintext)?;
    let form=api.get_upload_form(ciphertext.len() as u64).await.map_err(|_| "Could not get Signal upload form")?;
    let (cdn,cdn_key)=crate::attachments::upload(form,ciphertext).await?;
    let timestamp=now()?;
    let voice=content_type=="audio/mpeg"&&duration.is_some_and(|duration|duration.is_finite()&&duration>0.0&&duration<=30.0);
    let label=if voice{"Voice message"}else{label};
    let pointer=proto::AttachmentPointer{
        flags:if voice{Some(proto::attachment_pointer::Flags::VoiceMessage as u32)}else{None},
        audio_duration_seconds:if voice{duration.map(|duration|duration as f32)}else{None},
        attachment_identifier:Some(proto::attachment_pointer::AttachmentIdentifier::CdnKey(cdn_key)),
        cdn_number:Some(cdn),key:Some(key),digest:Some(digest),size:Some(size),content_type:Some(content_type.into()),
        upload_timestamp:Some(timestamp),..Default::default()
    };
    let own=account.aci.service_id_string();
    let message=proto::DataMessage{timestamp:Some(timestamp),attachments:vec![pointer],profile_key:Some(account.profile_key.to_vec()),..Default::default()};
    if peer.starts_with("group:"){return send_group_data(socket,api,store,state,account,peer,label,message).await;}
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
    let ephemeral=body.is_none()&&!sync&&proto::Content::decode(crate::messages::unpad(&plaintext).unwrap_or_default())
        .is_ok_and(|content|matches!(content.content,Some(proto::content::Content::TypingMessage(_))));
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
            let (attachments,details)=outgoing_details(&plaintext);
            save_message(
                &mut candidate,
                History {
                    peer: peer.into(),
                    body: body.into(),
                    timestamp,
                    outgoing: true,
                    status: "sending".into(),
                    attachments,details,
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
                ephemeral,
                !ephemeral,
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
    let socket=Arc::new(socket);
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
    state.sender_key_updated=true;
    retry_sender_envelopes(&mut state,&account,store).await?;
    history(&state);
    if state.read_receipts_enabled.is_none()||state.typing_indicators_enabled.is_none()||now()?.saturating_sub(state.contact_sync_requested)>24*60*60*1000 {
        let _=request_contacts(&api,store,&mut state,&account).await;
    }
    let mut receipts_tick=tokio::time::interval(std::time::Duration::from_secs(5));
    let mut contact_tick=tokio::time::interval(std::time::Duration::from_secs(60));
    let (contact_tx,mut contact_rx)=mpsc::channel(1);
    let mut contact_active=None;
    let (group_tx,mut group_rx)=mpsc::channel(1);
    let mut group_active=false;
    let mut group_tick=tokio::time::interval(std::time::Duration::from_secs(60));
    loop {
        tokio::select! {
            _=receipts_tick.tick()=>{
                let _=flush_delivery_receipts(&api,store,&mut state,&account).await;
            },
            _=group_tick.tick()=>{launch_group_fetch(&state,&mut group_active,&socket,&account,&group_tx);},
            Some((id,result))=group_rx.recv()=>{
                group_active=false;
                match result{
                    Ok(info)=>{
                        let before=state.pending_groups.len();
                        apply_group_messages(&mut state,&id,info,&account.aci.service_id_string());store.save_chat(&state)?;history(&state);
                        if state.pending_groups.len()<before{launch_group_fetch(&state,&mut group_active,&socket,&account,&group_tx);}
                    }
                    Err("Account is not a current group member")=>{state.pending_groups.retain(|item|item.id!=id);state.groups.remove(&id);store.save_chat(&state)?;history(&state);}
                    Err(_)=>{}
                }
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
                        Ok(()) => { state=candidate; let _=send_ack(http::StatusCode::OK); if let Some(signal)=state.call_signal.take(){emit(signal);} if let Some(notice)=state.call_notice.take(){
                            if notice["group"]==true&&notice["state"]=="ringing"{
                                let verified=async{let id=notice["peer"].as_str()?;let group=state.groups.get(id)?;let key=STANDARD.decode(&group.master_key).ok()?;let info=crate::groups::fetch(&socket,account.aci,account.pni?,&key).await.ok()?;Some(info.members.contains(notice["sender"].as_str()?))}.await.unwrap_or(false);
                                if verified&&notice["expires"].as_u64().unwrap_or_default()>now()?{emit(notice);}
                            }else{emit(notice);}
                        } if let Some(typing)=state.typing_notice.take(){emit(typing);} retry_sender_envelopes(&mut state,&account,store).await?; history(&state); launch_contact_download(&state,&mut contact_active,&contact_tx); launch_group_fetch(&state,&mut group_active,&socket,&account,&group_tx); }
                        Err(message) => { let _=send_ack(http::StatusCode::SERVICE_UNAVAILABLE); emit(json!({"event":"error","message":message})); break; }
                    }
                },
                Some(ServerEvent::Stopped(_))|None => { emit(json!({"event":"error","message":"Signal connection ended"})); break; },
                _ => {}
            },
            request=command.recv()=> match request {
                Some(request) if request["command"]=="send" => {
                    let result=match (request["peer"].as_str(),request["body"].as_str()) {
                        (Some(peer),Some(body)) if peer.starts_with("group:")=>send_group(&socket,&api,store,&mut state,&account,peer,body).await,
                        (Some(peer),Some(body))=>send(&api,store,&mut state,&account,peer,body).await,
                        _=>Err("Invalid message")
                    };
                    match result {
                        Ok(()) => {
                            if let Some(item)=state.history.last().cloned().filter(|item|item.outgoing && item.peer!=account.aci.service_id_string() && !item.peer.starts_with("group:")){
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
                        (Some(peer),Some(kind),Some(file))=>send_attachment(&socket,&api,store,&mut state,&account,peer,kind,file,request["duration"].as_f64()).await,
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
                        emit(json!({"event":"attachment","file":file,"type":kind,"peer":peer,"timestamp":time,"index":index,"duration":pointer.audio_duration_seconds}));
                        Ok::<(),&'static str>(())
                    }.await;
                    if let Err(message)=result{emit(json!({"event":"error","message":message}));}
                },
                Some(request) if request["command"]=="messageAction" => {
                    if let Err(message)=send_message_action(&api,store,&mut state,&account,&request).await{
                        emit(json!({"event":"error","message":message}));
                    }
                    history(&state);
                },
                Some(request) if request["command"]=="markRead" => {
                    if let Some(peer)=request["peer"].as_str(){
                        let _=mark_read(&api,store,&mut state,&account,peer).await;
                        history(&state);
                    }
                },
                Some(request) if request["command"]=="createGroup" => {
                    let result=async{
                        let title=request["title"].as_str().ok_or("Missing group title")?;
                        let pni=account.pni.ok_or("Group credentials unavailable")?;
                        let info=crate::groups::create(&socket,account.aci,pni,account.profile_key,title).await?;
                        let key=STANDARD.decode(&info.master_key).map_err(|_|"Invalid group key")?;
                        let id=crate::groups::identifier(&key)?;
                        state.groups.insert(id.clone(),info);store.save_chat(&state)?;
                        let data=proto::DataMessage{timestamp:Some(now()?),group_v2:Some(proto::GroupContextV2{master_key:Some(key),revision:Some(0),group_change:None}),..Default::default()};
                        let timestamp=data.timestamp.unwrap();
                        let sync=encode_sent_sync(proto::sync_message::Sent{timestamp:Some(timestamp),message:Some(data),..Default::default()});
                        let own=account.aci.service_id_string();
                        if send_payload(&api,store,&mut state,&account,&own,None,sync,timestamp,true).await.is_err(){emit(json!({"event":"error","message":"Group created; linked-device sync unavailable"}));}
                        emit(json!({"event":"resolved","peer":id,"username":title}));
                        Ok::<(),&'static str>(())
                    }.await;
                    if let Err(message)=result{emit(json!({"event":"error","message":message}));}history(&state);
                },
                Some(request) if request["command"]=="manageGroup"&&matches!(request["action"].as_str(),Some("accept"|"decline")) => {
                    let result=async{let id=request["peer"].as_str().ok_or("Missing group")?;let old=state.groups.get(id).ok_or("Group unavailable")?;let key=STANDARD.decode(&old.master_key).map_err(|_|"Invalid group key")?;
                        let (updated,change,recipients,revision)=crate::groups::respond_invite(&socket,account.aci,account.pni.ok_or("Group credentials unavailable")?,account.profile_key,&key,request["action"]=="accept").await?;
                        if let Some(info)=updated{state.groups.insert(id.into(),info);}else{state.groups.remove(id);state.pending_groups.retain(|item|item.id!=id);}
                        store.save_chat(&state)?;let timestamp=now()?;let own=account.aci.service_id_string();
                        let data=proto::DataMessage{timestamp:Some(timestamp),group_v2:Some(proto::GroupContextV2{master_key:Some(key),revision:Some(revision),group_change:Some(change)}),..Default::default()};
                        let payload=crate::messages::pad(&proto::Content{content:Some(proto::content::Content::DataMessage(data.clone())),..Default::default()}.encode_to_vec());let mut failed=false;
                        for peer in recipients{if peer!=own&&!state.blocked_peers.contains(&peer)&&send_payload(&api,store,&mut state,&account,&peer,None,payload.clone(),timestamp,false).await.is_err(){failed=true;}}
                        let sync=encode_sent_sync(proto::sync_message::Sent{timestamp:Some(timestamp),message:Some(data),..Default::default()});if send_payload(&api,store,&mut state,&account,&own,None,sync,timestamp,true).await.is_err(){failed=true;}
                        if failed{Err("Invitation updated; some notifications could not be delivered")}else{Ok(())}
                    }.await;
                    if let Err(message)=result{emit(json!({"event":"error","message":message}));}history(&state);
                },
                Some(request) if request["command"]=="manageGroup" => {
                    let result=async{
                        let id=request["peer"].as_str().ok_or("Missing group")?;
                        let action=request["action"].as_str().ok_or("Missing group action")?;
                        let value=request["value"].as_str().ok_or("Missing group value")?;
                        let old=state.groups.get(id).ok_or("Group unavailable")?;
                        let key=STANDARD.decode(&old.master_key).map_err(|_|"Invalid group key")?;
                        let pni=account.pni.ok_or("Group credentials unavailable")?;
                        let (info,change,recipients)=crate::groups::update(&socket,account.aci,pni,&key,action,value).await?;
                        let timestamp=now()?;let own=account.aci.service_id_string();
                        let data=proto::DataMessage{timestamp:Some(timestamp),group_v2:Some(proto::GroupContextV2{master_key:Some(key),revision:Some(info.revision),group_change:Some(change)}),..Default::default()};
                        state.groups.insert(id.into(),info);store.save_chat(&state)?;
                        let payload=crate::messages::pad(&proto::Content{content:Some(proto::content::Content::DataMessage(data.clone())),..Default::default()}.encode_to_vec());
                        let mut failed=false;
                        for peer in recipients{if peer!=own&&send_payload(&api,store,&mut state,&account,&peer,None,payload.clone(),timestamp,false).await.is_err(){failed=true;}}
                        let sync=encode_sent_sync(proto::sync_message::Sent{timestamp:Some(timestamp),message:Some(data),..Default::default()});
                        if send_payload(&api,store,&mut state,&account,&own,None,sync,timestamp,true).await.is_err(){failed=true;}
                        if failed{Err("Group updated; some notifications could not be delivered")}else{Ok(())}
                    }.await;
                    if let Err(message)=result{emit(json!({"event":"error","message":message}));}history(&state);
                },
                Some(request) if request["command"]=="conversation" => {
                    let result=match (request["peer"].as_str(),request["action"].as_str()){
                        (Some(peer),Some(action))=>set_conversation(&mut state,peer,action).and_then(|_|store.save_chat(&state)),
                        _=>Err("Invalid conversation action"),
                    };
                    if let Err(message)=result{emit(json!({"event":"error","message":message}));}
                    history(&state);
                },
                Some(request) if request["command"]=="typing" => {
                    if let (Some(peer),Some(started))=(request["peer"].as_str(),request["started"].as_bool()){
                        let _=send_typing(&api,store,&mut state,&account,peer,started).await;
                    }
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
                    let result=async{let mut setup=media_setup(&socket,account.device).await?;
                        if let Some(peer)=request["peer"].as_str().filter(|p|p.starts_with("group:")){
                            let group=state.groups.get(peer).ok_or("Group unavailable")?;
                            let key=STANDARD.decode(&group.master_key).map_err(|_|"Invalid group key")?;
                            setup["group"]=crate::groups::call_setup(&socket,account.aci,account.pni.ok_or("Group credentials unavailable")?,&key).await?;
                        }Ok::<_,&'static str>(setup)}.await;
                    match result{
                        Ok(value)=>emit(value),
                        Err(message)=>emit(json!({"event":"error","message":message})),
                    }
                },
                Some(request) if request["command"]=="groupHttp" => {
                    let response=async{
                        let url=url::Url::parse(request["url"].as_str().ok_or("Missing SFU URL")?).map_err(|_|"Invalid SFU URL")?;
                        let method=http::Method::from_bytes(request["method"].as_str().ok_or("Missing SFU method")?.as_bytes()).map_err(|_|"Invalid SFU method")?;
                        if !matches!(method,http::Method::GET|http::Method::PUT|http::Method::POST|http::Method::DELETE){return Err("Unsupported SFU method");}
                        let mut headers=http::HeaderMap::new();if let Some(values)=request["headers"].as_object(){for (name,value) in values{if name.eq_ignore_ascii_case("authorization")||name.eq_ignore_ascii_case("content-type")||name.eq_ignore_ascii_case("x-room-id"){headers.insert(http::header::HeaderName::from_bytes(name.as_bytes()).map_err(|_|"Invalid SFU header")?,value.as_str().ok_or("Invalid SFU header")?.parse().map_err(|_|"Invalid SFU header")?);}}}
                        headers.insert(http::header::USER_AGENT,format!("Signal-Desktop/{} Linux (SignalJibo)",include_str!("../desktop-version.txt").trim()).parse().map_err(|_|"Invalid SFU user agent")?);
                        headers.insert("x-signal-agent","OWD".parse().unwrap());
                        let body=STANDARD.decode(request["body"].as_str().unwrap_or("")).map_err(|_|"Invalid SFU body")?;if body.len()>65536{return Err("SFU request too large");}
                        let (status,_,body)=crate::attachments::https_request(&url,method,headers,body,1024*1024,&["sfu.voip.signal.org"]).await?;
                        let diagnostic=if !status.is_success(){let lower=String::from_utf8_lossy(&body).to_lowercase();["user-agent","user agent","header","ice","dhe","room","auth","json","version","request","missing","invalid"].iter().filter(|word|lower.contains(**word)).copied().collect::<Vec<_>>().join(" ")}else{String::new()};
                        Ok::<_,&'static str>(json!({"event":"groupHttp","command":"groupHttpResponse","requestId":request["requestId"],"status":status.as_u16(),"body":STANDARD.encode(body),"diagnostic":diagnostic}))
                    }.await;
                    emit(response.unwrap_or_else(|error|json!({"event":"groupHttp","command":"groupHttpResponse","requestId":request["requestId"],"status":602,"body":"","diagnostic":error})));
                },
                Some(request) if request["command"]=="signal" && request["kind"]=="groupOpaque" => {
                    let result=async{
                        let id=request["peer"].as_str().ok_or("Missing group call")?;
                        let old=state.groups.get(id).ok_or("Group unavailable")?;
                        let key=STANDARD.decode(&old.master_key).map_err(|_|"Invalid group key")?;
                        let info=crate::groups::fetch(&socket,account.aci,account.pni.ok_or("Group credentials unavailable")?,&key).await?;
                        let mut targets=Vec::new();
                        let decode=|value:&str|->Option<String>{let raw=STANDARD.decode(value).ok()?;let id=ServiceId::parse_from_service_id_binary(&raw)?;matches!(id,ServiceId::Aci(_)).then(||id.service_id_string())};
                        if let Some(recipient)=request["recipient"].as_str(){targets.push(decode(recipient).ok_or("Invalid group recipient")?);}
                        else if let Some(recipients)=request["recipients"].as_array(){for item in recipients{targets.push(decode(item.as_str().ok_or("Invalid group recipient")?).ok_or("Invalid group recipient")?);}}
                        if targets.is_empty(){targets.extend(info.members.iter().cloned());}
                        let own=account.aci.service_id_string();let payload=call_content(media_message(&request)?);let timestamp=now()?;
                        for target in targets{if info.members.contains(&target)&&!state.blocked_peers.contains(&target){let _=send_payload(&api,store,&mut state,&account,&target,None,payload.clone(),timestamp,target==own).await;}}
                        Ok::<(),&'static str>(())
                    }.await;
                    if let Err(message)=result{emit(json!({"event":"error","message":message}));}
                },
                Some(request) if request["command"]=="signal" => {
                    let result=if let Some(peer)=request["peer"].as_str(){
                        match media_message(&request){Ok(message)=>send_payload(&api,store,&mut state,&account,peer,None,call_content(message),now()?,false).await,Err(error)=>Err(error)}
                    }else{Err("Missing call recipient")};
                    emit(json!({"event":"signalResult","command":"sent","id":request["id"],"ok":result.is_ok()}));
                    if let Err(message)=result{emit(json!({"event":"error","message":message}));}
                },
                Some(request) if request["command"]=="call" && request["peer"].as_str().is_some_and(|id|id.starts_with("group:"))&&request["action"]=="decline" => {
                    let result=async{let peer=request["peer"].as_str().ok_or("Missing group")?;let group=state.groups.get(peer).ok_or("Group unavailable")?;let id=request["id"].as_str().and_then(|id|id.parse::<i64>().ok()).ok_or("Invalid ring id")?;
                        let group_id=STANDARD.decode(peer.strip_prefix("group:").ok_or("Invalid group")?).map_err(|_|"Invalid group id")?;
                        if !group.members.contains(&account.aci.service_id_string()){return Err("Group unavailable");}
                        let data=GroupRingMessage{intention:None,response:Some(GroupRingFields{group_id:Some(group_id),kind:Some(2),ring_id:Some(id)})}.encode_to_vec();
                        let payload=call_content(proto::CallMessage{opaque:Some(proto::call_message::Opaque{data:Some(data),urgency:Some(1)}),..Default::default()});
                        let own=account.aci.service_id_string();let _=send_payload(&api,store,&mut state,&account,&own,None,payload,now()?,true).await;
                        emit(json!({"event":"call","id":id.to_string(),"peer":peer,"state":"ended","group":true}));Ok::<(),&'static str>(())}.await;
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
            typing_indicators_enabled: None,
            typing_notice: None,
            pinned_peers: BTreeSet::new(),
            archived_peers: BTreeSet::new(),
            groups: BTreeMap::new(),
            pending_groups: Vec::new(),
            pending_sender_envelopes: Vec::new(),
            sender_key_updated: false,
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
                details: MessageDetails::default(),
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
            typing_indicators_enabled: None,
            typing_notice: None,
            pinned_peers: BTreeSet::new(),
            archived_peers: BTreeSet::new(),
            groups: BTreeMap::new(),
            pending_groups: Vec::new(),
            pending_sender_envelopes: Vec::new(),
            sender_key_updated: false,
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
                details: MessageDetails::default(),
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
            typing_indicators_enabled: None,
            typing_notice: None,
            pinned_peers: BTreeSet::new(),
            archived_peers: BTreeSet::new(),
            groups: BTreeMap::new(),
            pending_groups: Vec::new(),
            pending_sender_envelopes: Vec::new(),
            sender_key_updated: false,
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

    #[tokio::test]
    async fn sender_key_ratchet_survives_serialization() {
        use super::*;
        use crate::protocol_store::SenderKeys;
        let mut send=SenderKeys::default();
        let mut receive=SenderKeys::default();
        let sender=ProtocolAddress::new("02020202-0202-0202-0202-020202020202".into(),DeviceId::new(2).unwrap());
        let distribution=uuid::Uuid::from_bytes([9;16]);
        let key=libsignal_protocol::create_sender_key_distribution_message(&sender,distribution,&mut send,&mut rand::rng()).await.unwrap();
        libsignal_protocol::process_sender_key_distribution_message(&sender,&key,&mut receive).await.unwrap();
        let serialized=serde_json::to_vec(&receive).unwrap();
        let mut receive:SenderKeys=serde_json::from_slice(&serialized).unwrap();
        let encrypted=libsignal_protocol::group_encrypt(&mut send,&sender,distribution,b"Group text fixture",&mut rand::rng()).await.unwrap();
        assert_eq!(libsignal_protocol::group_decrypt(encrypted.serialized(),&mut receive,&sender).await.unwrap(),b"Group text fixture");
        assert!(libsignal_protocol::group_decrypt(encrypted.serialized(),&mut receive,&sender).await.is_err());
    }

    #[tokio::test]
    async fn group_messages_require_current_authenticated_membership() {
        use super::*;
        let mut demo=Demo::new().await.unwrap();
        let own=demo.account.aci.service_id_string();let peer=demo.peer.aci.service_id_string();
        let key=[7u8;32];let id=crate::groups::identifier(&key).unwrap();
        let data=proto::DataMessage{body:Some("Group fixture".into()),timestamp:Some(123),group_v2:Some(proto::GroupContextV2{master_key:Some(key.to_vec()),revision:Some(3),group_change:None}),..Default::default()};
        queue_group(&mut demo.state,&peer,false,data.clone());
        queue_group(&mut demo.state,"03030303-0303-0303-0303-030303030303",false,proto::DataMessage{timestamp:Some(124),..data});
        let info=crate::groups::GroupInfo{master_key:STANDARD.encode(key),title:"Synthetic group".into(),revision:3,members:BTreeSet::from([own,peer]),admins:BTreeSet::new(),pending:BTreeSet::new(),timer:0,announcements_only:false,terminated:false};
        apply_group_messages(&mut demo.state,&id,info,&demo.account.aci.service_id_string());
        let messages:Vec<_>=demo.state.history.iter().filter(|item|item.peer==id).collect();
        assert_eq!(messages.len(),1);
        assert_eq!(messages[0].body,"Group fixture");
        assert!(demo.state.pending_groups.is_empty());
    }

    #[tokio::test]
    async fn message_modifiers_preserve_authorship_and_timestamp() {
        use super::*;
        let mut demo=Demo::new().await.unwrap();
        let own=demo.account.aci.service_id_string();
        let peer=demo.peer.aci.service_id_string();
        let timestamp=1000;
        save_message(&mut demo.state,History{peer:peer.clone(),body:"Original".into(),timestamp,outgoing:true,status:"sent".into(),attachments:Vec::new(),details:MessageDetails::default()});
        let edit=proto::EditMessage{target_sent_timestamp:Some(timestamp),data_message:Some(proto::DataMessage{timestamp:Some(2000),body:Some("Edited".into()),..Default::default()})};
        apply_edit(&mut demo.state,&own,&peer,&peer,&edit);
        assert_eq!(demo.state.history.last().unwrap().body,"Original");
        apply_edit(&mut demo.state,&own,&peer,&own,&edit);
        assert_eq!(demo.state.history.last().unwrap().body,"Edited");
        assert_eq!(demo.state.history.last().unwrap().timestamp,timestamp);
        let reaction=proto::DataMessage{timestamp:Some(2100),reaction:Some(proto::data_message::Reaction{emoji:Some("👍".into()),target_author_aci_binary:Some(demo.account.aci.service_id_binary()),target_sent_timestamp:Some(timestamp),..Default::default()}),..Default::default()};
        assert!(apply_data_modifier(&mut demo.state,&own,&peer,&peer,&reaction));
        assert_eq!(demo.state.history.last().unwrap().details.reactions.get(&peer).map(String::as_str),Some("👍"));
        let delete=proto::DataMessage{timestamp:Some(2200),delete:Some(proto::data_message::Delete{target_sent_timestamp:Some(timestamp)}),..Default::default()};
        apply_data_modifier(&mut demo.state,&own,&peer,&peer,&delete);
        assert!(!demo.state.history.last().unwrap().details.deleted);
        apply_data_modifier(&mut demo.state,&own,&peer,&own,&delete);
        assert!(demo.state.history.last().unwrap().details.deleted);
        assert_eq!(demo.state.history.last().unwrap().body,"Message deleted");
        apply_edit(&mut demo.state,&own,&peer,&own,&edit);
        assert_eq!(demo.state.history.last().unwrap().body,"Message deleted");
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
    async fn group_rings_require_known_membership_and_fresh_signaling(){
        use super::*;
        let mut demo=Demo::new().await.unwrap();let own=demo.account.aci.service_id_string();let peer=demo.peer.aci.service_id_string();
        let key=[9u8;32];let id=crate::groups::identifier(&key).unwrap();let group_id=STANDARD.decode(id.strip_prefix("group:").unwrap()).unwrap();
        let ring=GroupRingMessage{intention:Some(GroupRingFields{group_id:Some(group_id),kind:Some(0),ring_id:Some(-7)}),response:None};
        let mut signal=json!({"kind":"groupOpaque","peer":peer,"age":2,"opaque":STANDARD.encode(ring.encode_to_vec())});
        assert!(group_ring_notice(&demo.state,&demo.account,&signal,100_000).is_none());
        demo.state.groups.insert(id.clone(),crate::groups::GroupInfo{master_key:STANDARD.encode(key),title:"Test".into(),revision:0,members:BTreeSet::from([own,peer]),admins:BTreeSet::new(),pending:BTreeSet::new(),timer:0,announcements_only:false,terminated:false});
        let notice=group_ring_notice(&demo.state,&demo.account,&signal,100_000).unwrap();assert_eq!(notice["id"],"-7");assert_eq!(notice["peer"],id);assert_eq!(notice["expires"],158_000);
        signal["age"]=json!(60);assert!(group_ring_notice(&demo.state,&demo.account,&signal,100_000).is_none());
    }

    #[tokio::test]
    async fn local_archive_pin_and_new_message_transitions(){
        use super::*;
        let mut demo=Demo::new().await.unwrap();let peer=demo.peer.aci.service_id_string();
        assert!(set_conversation(&mut demo.state,"unknown","pin").is_err());
        set_conversation(&mut demo.state,&peer,"pin").unwrap();assert!(demo.state.pinned_peers.contains(&peer));
        set_conversation(&mut demo.state,&peer,"archive").unwrap();assert!(demo.state.archived_peers.contains(&peer));assert!(!demo.state.pinned_peers.contains(&peer));
        save_message(&mut demo.state,History{peer:peer.clone(),body:"New".into(),timestamp:987,outgoing:false,status:"received".into(),attachments:Vec::new(),details:MessageDetails::default()});
        assert!(!demo.state.archived_peers.contains(&peer));
        set_conversation(&mut demo.state,&peer,"pin").unwrap();set_conversation(&mut demo.state,&peer,"unpin").unwrap();assert!(demo.state.pinned_peers.is_empty());
    }

    #[tokio::test]
    async fn typing_requires_phone_permission_and_known_unblocked_peer() {
        use super::*;
        let mut demo=Demo::new().await.unwrap();
        let peer=demo.peer.aci.service_id_string();
        assert!(!typing_allowed(&demo.state,&peer));
        demo.state.typing_indicators_enabled=Some(true);
        demo.state.history.clear();
        assert!(!typing_allowed(&demo.state,&peer));
        save_message(&mut demo.state,History{peer:peer.clone(),body:"test".into(),timestamp:987,outgoing:false,status:"received".into(),attachments:Vec::new(),details:MessageDetails::default()});
        assert!(typing_allowed(&demo.state,&peer));
        let mut typing=proto::TypingMessage{timestamp:Some(100_000),action:Some(proto::typing_message::Action::Started as i32),group_id:None};
        assert_eq!(typing_event(&peer,&typing,100_001).unwrap()["started"],true);
        assert!(typing_event(&peer,&typing,115_001).is_none());
        typing.group_id=Some(vec![1;32]);assert!(typing_event(&peer,&typing,100_001).is_none());
        demo.state.blocked_peers.insert(peer.clone());assert!(!typing_allowed(&demo.state,&peer));
    }

    #[tokio::test]
    async fn receipts_only_update_the_addressed_outgoing_message_and_do_not_regress() {
        use super::*;
        let mut demo=Demo::new().await.unwrap();
        let peer=demo.peer.aci.service_id_string();
        demo.state.read_receipts_enabled=Some(true);
        save_message(&mut demo.state,History{peer:peer.clone(),body:"receipt test".into(),timestamp:987,outgoing:true,status:"sent".into(),attachments:Vec::new(),details:MessageDetails::default()});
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
