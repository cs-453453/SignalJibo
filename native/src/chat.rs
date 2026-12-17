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
        Auth, RequestError,
        messages::{AuthenticatedChatApi, SingleOutboundMessage, UnsealedSendFailure},
    },
    grpc::keys::{DeviceSpecifier, PublicEcPreKey, PublicKemPreKey},
};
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
    uploaded: bool,
    history: Vec<History>,
    seen: Vec<String>,
    #[serde(skip)]
    call_notice: Option<Value>,
}
#[derive(Clone, Serialize, Deserialize)]
struct History {
    peer: String,
    body: String,
    timestamp: u64,
    outgoing: bool,
    status: String,
}
struct Account {
    aci: Aci,
    pni: Option<libsignal_protocol::Pni>,
    device: DeviceId,
    password: String,
    number: Option<String>,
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
    let mut state = ProtocolState::new(identity, registration, signed, kyber)
        .await
        .map_err(|_| "Invalid protocol keys")?;
    let mut rng = rand::rng();
    let ec_start = rng.random_range(1..0xffff00u32);
    let kem_start = rng.random_range(1..0xffff00u32);
    for i in 0..KEY_COUNT as u32 {
        let id = (ec_start + i).into();
        let key = PreKeyRecord::new(id, &KeyPair::generate(&mut rng));
        state
            .prekeys
            .save_pre_key(id, &key)
            .await
            .map_err(|_| "Could not save prekeys")?;
        let mut kid = kem_start + i;
        if kid >= state.kyber.last_resort {
            kid += 1;
        }
        let pq = KyberPreKeyRecord::generate(
            kem::KeyType::Kyber1024,
            kid.into(),
            identity.private_key(),
        )
        .map_err(|_| "Could not generate Kyber key")?;
        state
            .kyber
            .save_kyber_pre_key(kid.into(), &pq)
            .await
            .map_err(|_| "Could not save Kyber keys")?;
    }
    Ok(state)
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
        uploaded: false,
        history: Vec::new(),
        seen: Vec::new(),
        call_notice: None,
    };
    store.save_chat(&state)?;
    Ok(state)
}
async fn upload_keys(
    api: &Api,
    kind: ServiceIdKind,
    state: &ProtocolState,
) -> Result<(), &'static str> {
    let ec: Vec<_> = state
        .prekeys
        .0
        .iter()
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
        .filter(|(id, _)| **id != state.kyber.last_resort)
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
    emit(json!({"event":"history", "messages": state.history}));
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
    if envelope.r#type() == proto::envelope::Type::ServerDeliveryReceipt {
        return Ok(());
    }
    let destination = service_id(
        envelope.destination_service_id_binary.as_deref(),
        envelope.destination_service_id.as_deref(),
    )
    .ok_or("Missing message destination")?;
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
    let (peer, plaintext) = if envelope.r#type() == proto::envelope::Type::UnidentifiedSender {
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
        (result.sender_uuid, result.message)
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
        (peer, plain)
    };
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
    if let Ok((body, timestamp)) = crate::messages::decode_text(&plaintext) {
        save_message(
            state,
            History {
                peer,
                body,
                timestamp,
                outgoing: false,
                status: "received".into(),
            },
        );
    }
    if let Some(guid) = guid {
        state.seen.push(guid);
        if state.seen.len() > 2000 {
            state.seen.remove(0);
        }
    }
    Ok(())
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
    let timestamp = now()?;
    let plaintext = crate::messages::encode_text(body, timestamp)?;
    send_payload(
        api,
        store,
        state,
        account,
        peer,
        Some(body),
        plaintext,
        timestamp,
    )
    .await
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
) -> Result<(), &'static str> {
    let destination =
        ServiceId::parse_from_service_id_string(peer).ok_or("Enter a valid Signal service ID")?;
    if destination == ServiceId::from(account.aci) {
        return Err("Self messaging is not available yet");
    }
    let peer = destination.service_id_string();
    let peer = peer.as_str();
    let local = ProtocolAddress::new(account.aci.service_id_string(), account.device);
    let mut candidate = state.clone();
    // Only fetch one-time prekeys for a new account/device list or after a mismatched-device response.
    let mut devices = candidate.aci.sessions.devices(peer);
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
                let remote = ProtocolAddress::new(peer.into(), device);
                let protocol = &mut candidate.aci;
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
                },
            );
        }
        // Never send ciphertext before durable ratchet state. A crash may leave status unknown, but cannot roll back keys.
        store.save_chat(&candidate)?;
        *state = candidate.clone();
        match api
            .send_message(
                destination,
                Timestamp::from_epoch_millis(timestamp),
                &outgoing,
                false,
                true,
            )
            .await
        {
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
                    if !refresh.contains(&device) {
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
    let linked = store.load_linked()?;
    let account = account(&linked)?;
    let mut state = load(store, &linked).await?;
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
    if !state.uploaded {
        upload_keys(&api, ServiceIdKind::Aci, &state.aci).await?;
        if let Some(pni) = &state.pni {
            upload_keys(&api, ServiceIdKind::Pni, pni).await?;
        }
        state.uploaded = true;
        store.save_chat(&state)?;
    }
    let (tx, mut command) = mpsc::channel::<Value>(16);
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if line.len() > 8192 {
                continue;
            }
            if let Ok(value) = serde_json::from_str(&line) {
                if tx.blocking_send(value).is_err() {
                    break;
                }
            }
        }
    });
    emit(json!({"event":"connected"}));
    history(&state);
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Some(ServerEvent::IncomingMessage{envelope,server_delivery_timestamp,send_ack,..}) => {
                    let mut candidate=state.clone();
                    match receive(&mut candidate,&account,&envelope,server_delivery_timestamp).await.and_then(|_|store.save_chat(&candidate)) {
                        Ok(()) => { state=candidate; let _=send_ack(http::StatusCode::OK); if let Some(notice)=state.call_notice.take(){emit(notice);} history(&state); }
                        Err(message) => { let _=send_ack(http::StatusCode::SERVICE_UNAVAILABLE); emit(json!({"event":"error","message":message})); break; }
                    }
                },
                Some(ServerEvent::Stopped(_))|None => { emit(json!({"event":"error","message":"Signal connection ended"})); break; },
                _ => {}
            },
            request=command.recv()=> match request {
                Some(request) if request["command"]=="send" => {
                    let result=match (request["peer"].as_str(),request["body"].as_str()) { (Some(peer),Some(body)) => send(&api,store,&mut state,&account,peer,body).await, _=>Err("Invalid message") };
                    if let Err(message)=result {emit(json!({"event":"error","message":message}));} history(&state);
                },
                Some(request) if request["command"]=="call" => {
                    if request["action"] == "decline" {
                        if let (Some(peer),Some(id)) = (request["peer"].as_str(),request["id"].as_str().and_then(|id|id.parse::<u64>().ok())) {
                            let payload = call_content(proto::CallMessage {hangup:Some(proto::call_message::Hangup{
                                id:Some(id),r#type:Some(proto::call_message::hangup::Type::HangupNormal as i32),device_id:None
                            }),..Default::default()});
                            match send_payload(&api,store,&mut state,&account,peer,None,payload,now()?).await {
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
    let identity = IdentityKeyPair::generate(&mut rand::rng());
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
        &serde_json::to_vec(&json!({"uuid":uuid::Uuid::from_bytes(id).to_string(),"deviceId":2}))
            .map_err(|_| "Synthetic response failed")?,
    )?;
    let value = prepared.private_state(Some(device_id))?;
    Ok((account(&value)?, initialize_keys(&value["aciKeys"]).await?))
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
            uploaded: true,
            history: Vec::new(),
            seen: Vec::new(),
            call_notice: None,
        };
        save_message(
            &mut state,
            History {
                peer: peer.aci.service_id_string(),
                body: "Send me a message to test encryption.".into(),
                timestamp: now()?,
                outgoing: false,
                status: "synthetic".into(),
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
            uploaded: true,
            history: Vec::new(),
            seen: Vec::new(),
            call_notice: None,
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
    #[tokio::test]
    async fn encrypted_offer_wakes_the_call_surface() {
        let mut demo = super::Demo::new().await.unwrap();
        let notice = demo.offer().await.unwrap().unwrap();
        assert_eq!(notice["state"], "ringing");
        assert_eq!(notice["id"], "42");
        assert_eq!(notice["video"], true);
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
