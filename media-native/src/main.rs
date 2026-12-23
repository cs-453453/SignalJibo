// SPDX-License-Identifier: AGPL-3.0-only
//! Process-local direct calling adapter for Signal's RingRTC native platform.
//! The caller supplies authenticated signaling and starts this process only
//! when the user initiates or explicitly accepts a call.
use anyhow::{Context, Result, anyhow, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ringrtc::{
    common::{CallConfig, CallId, CallMediaType, DataMode, DeviceId},
    core::{call_manager::{CallManager,CreateGroupCallParams}, group_call, signaling},
    lite::{
        http,
        sfu::{DemuxId, UserId,GroupMember},
    },
    native::{
        CallState, CallStateHandler, GroupUpdate, GroupUpdateHandler, NativeCallContext,
        NativePlatform, SignalingSender,
    },
    webrtc::{
        media::{AudioTrack, VideoTrack, VideoFrame, VideoPixelFormat, VideoSink, VideoSource},
        peer_connection::AudioLevel,
        peer_connection_factory::{AudioConfig, IceServer, PeerConnectionFactory},
        peer_connection_observer::NetworkRoute,
    },
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io::{BufRead, Write},
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

enum Control {
    Input(Value),
    Signal(Value),
    State {
        peer: String,
        id: CallId,
        state: CallState,
    },
    Group(GroupUpdate),
    End,
}

#[derive(Clone)]
struct CallCallbacks {
    control: mpsc::Sender<Control>,
}
impl SignalingSender for CallCallbacks {
    fn send_signaling(
        &self,
        recipient: &str,
        id: CallId,
        receiver: Option<DeviceId>,
        message: signaling::Message,
    ) -> Result<()> {
        let mut value = json!({"event":"signal", "peer":recipient, "id":id.as_u64().to_string(), "destinationDevice":receiver});
        match message {
            signaling::Message::Offer(offer) => {
                value["kind"] = json!("offer");
                value["video"] = json!(offer.call_media_type == CallMediaType::Video);
                value["opaque"] = json!(STANDARD.encode(offer.opaque));
            }
            signaling::Message::Answer(answer) => {
                value["kind"] = json!("answer");
                value["opaque"] = json!(STANDARD.encode(answer.opaque));
            }
            signaling::Message::Ice(ice) => {
                value["kind"] = json!("ice");
                value["candidates"] = json!(
                    ice.candidates
                        .into_iter()
                        .map(|candidate| STANDARD.encode(candidate.opaque))
                        .collect::<Vec<_>>()
                );
            }
            signaling::Message::Hangup(hangup) => {
                let (kind, device) = hangup.to_type_and_device_id();
                value["kind"] = json!("hangup");
                value["hangupType"] = json!(kind as i32);
                value["hangupDevice"] = json!(device);
            }
            signaling::Message::Busy => value["kind"] = json!("busy"),
        }
        self.control
            .send(Control::Signal(value))
            .map_err(|_| anyhow!("Call controller closed"))
    }
    fn send_call_message(
        &self,
        user: UserId,
        message: Vec<u8>,
        _: group_call::SignalingMessageUrgency,
    ) -> Result<()> {
        self.control.send(Control::Signal(json!({"event":"signal","kind":"groupOpaque","recipient":STANDARD.encode(user),"opaque":STANDARD.encode(message)}))).map_err(|_|anyhow!("Call controller closed"))
    }
    fn send_call_message_to_group(
        &self,
        group: group_call::GroupId,
        message: Vec<u8>,
        _: group_call::SignalingMessageUrgency,
        recipients: HashSet<UserId>,
    ) -> Result<()> {
        self.control.send(Control::Signal(json!({"event":"signal","kind":"groupOpaque","group":STANDARD.encode(group),"recipients":recipients.iter().map(|id|STANDARD.encode(id)).collect::<Vec<_>>(),"opaque":STANDARD.encode(message)}))).map_err(|_|anyhow!("Call controller closed"))
    }
    fn send_call_message_to_adhoc_group(
        &self,
        _: Vec<u8>,
        _: group_call::SignalingMessageUrgency,
        _: u64,
        _: HashMap<UserId, Vec<u8>>,
    ) -> Result<()> {
        bail!("Group calling is not available")
    }
}
impl CallStateHandler for CallCallbacks {
    fn handle_call_state(&self, peer: &str, id: CallId, state: CallState) -> Result<()> {
        self.control
            .send(Control::State {
                peer: peer.into(),
                id,
                state,
            })
            .map_err(|_| anyhow!("Call controller closed"))
    }
    fn handle_remote_audio_state(&self, _: &str, _: bool) -> Result<()> {
        Ok(())
    }
    fn handle_remote_video_state(&self, _: &str, _: bool) -> Result<()> {
        Ok(())
    }
    fn handle_remote_sharing_screen(&self, _: &str, _: bool) -> Result<()> {
        Ok(())
    }
    fn handle_network_route(&self, _: &str, _: NetworkRoute) -> Result<()> {
        Ok(())
    }
    fn handle_audio_levels(&self, _: &str, _: AudioLevel, _: AudioLevel) -> Result<()> {
        Ok(())
    }
    fn handle_low_bandwidth_for_video(&self, _: &str, _: bool) -> Result<()> {
        Ok(())
    }
}
impl GroupUpdateHandler for CallCallbacks {
    fn handle_group_update(&self, update: GroupUpdate) -> Result<()> {
        self.control.send(Control::Group(update)).map_err(|_|anyhow!("Call controller closed"))
    }
}
impl http::Delegate for CallCallbacks {
    fn send_request(&self, id: u32, request: http::Request) {
        let _=self.control.send(Control::Signal(json!({"event":"groupHttp","requestId":id,"url":request.url,"method":format!("{:?}",request.method).to_uppercase(),"headers":request.headers,"body":STANDARD.encode(request.body.unwrap_or_default())})));
    }
}

#[derive(Clone)]
struct FrameSink {
    frames: mpsc::SyncSender<Value>,
    last: Arc<Mutex<Option<Instant>>>,
}
impl VideoSink for FrameSink {
    fn on_video_frame(&self, _: DemuxId, frame: VideoFrame) {
        let Ok(mut last) = self.last.lock() else {
            return;
        };
        if last.is_some_and(|previous| previous.elapsed() < Duration::from_millis(100)) {
            return;
        }
        *last = Some(Instant::now());
        let frame = frame.scale(320, 240);
        if let Some(bytes) = frame.as_i420() {
            let _=self.frames.try_send(json!({"event":"frame","format":"i420","width":320,"height":240,"data":STANDARD.encode(bytes)}));
        } else {
            let mut bytes = vec![0; 320 * 240 * 4];
            if frame.to_rgba(&mut bytes) {
                let _=self.frames.try_send(json!({"event":"frame","format":"rgba","width":320,"height":240,"data":STANDARD.encode(bytes)}));
            }
        }
    }
    fn box_clone(&self) -> Box<dyn VideoSink> {
        Box::new(self.clone())
    }
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key].as_str().context("Missing call field")
}
fn bytes(value: &Value, key: &str) -> Result<Vec<u8>> {
    Ok(STANDARD.decode(text(value, key)?)?)
}
fn call_id(value: &Value) -> Result<CallId> {
    let id = text(value, "id")?.parse::<u64>()?;
    if id == 0 {
        bail!("Invalid call ID");
    }
    Ok(CallId::new(id))
}
fn device(value: &Value, name: &str) -> Result<DeviceId> {
    let id = value[name].as_u64().context("Missing device ID")?;
    let id = DeviceId::try_from(id)?;
    if id == 0 {
        bail!("Invalid device ID");
    }
    Ok(id)
}

struct Engine {
    manager: CallManager<NativePlatform>,
    context: NativeCallContext,
    source: VideoSource,
    audio: AudioTrack,
    video: VideoTrack,
    local_device: DeviceId,
    accept_incoming: Option<CallId>,
    group: Option<group_call::ClientId>,
    group_config: Option<Value>,
    group_joined: bool,
    group_connected: bool,
    group_should_ring: bool,
    factory: PeerConnectionFactory,
    frames: FrameSink,
    http: http::DelegatingClient,
}
impl Engine {
    fn new(setup: &Value, callbacks: CallCallbacks, frames: FrameSink) -> Result<Self> {
        let local_device = device(setup, "device")?;
        let mut factory = PeerConnectionFactory::new(&AudioConfig::default(), false, "", None)?;
        // This process is started only after the UI grants permission for an
        // actual call. The host-only generated-video test disables audio in a disposable checkout.
        if cfg!(target_os = "linux") && cfg!(target_arch = "arm") {
            if factory.audio_backend().as_deref() != Some("alsa") {
                bail!("Jibo ALSA audio device initialization failed");
            }
        } else {
            ringrtc::bin::utils::audio::set_default_audio_devices(&mut factory)?;
        }
        let audio = factory.create_outgoing_audio_track()?;
        let source = factory.create_outgoing_video_source()?;
        let video = factory.create_outgoing_video_track(&source)?;
        video.set_enabled(setup["video"].as_bool().unwrap_or(true));
        let mut ice = Vec::new();
        if let Some(relays) = setup["relays"].as_array() {
            for relay in relays {
                let user = text(relay, "username")?;
                let password = text(relay, "password")?;
                let hostname = relay["hostname"].as_str().unwrap_or("");
                let urls = relay["urls"]
                    .as_array()
                    .context("Missing relay URLs")?
                    .iter()
                    .map(|url| url.as_str().context("Invalid relay URL").map(str::to_owned))
                    .collect::<Result<Vec<_>>>()?;
                if [user, password, hostname]
                    .iter()
                    .any(|value| value.contains('\0'))
                    || urls.iter().any(|url| url.contains('\0'))
                {
                    bail!("Invalid relay configuration");
                }
                if !urls.is_empty() {
                    ice.push(IceServer::new(
                        user.into(),
                        password.into(),
                        hostname.into(),
                        urls,
                    ));
                }
            }
        }
        let context = NativeCallContext::new(
            setup["hideIp"].as_bool().unwrap_or(true),
            ice,
            audio.clone(),
            video.clone(),
            Box::new(frames.clone()),
        );
        let http = http::DelegatingClient::new(callbacks.clone());
        let platform = NativePlatform::new(
            factory.clone(),
            Box::new(callbacks.clone()),
            false,
            Box::new(callbacks.clone()),
            Box::new(callbacks),
        );
        let manager = CallManager::new(platform, http.clone())?;
        Ok(Self {
            manager,
            context,
            source,
            audio,
            video,
            local_device,
            accept_incoming: None,group:None,group_config:setup.get("group").cloned(),group_joined:false,group_connected:false,group_should_ring:false,factory,frames,http,
        })
    }
    fn receive(&mut self, value: &Value) -> Result<()> {
        if value["kind"]=="groupOpaque"{
            self.manager.received_call_message(bytes(value,"sender")?,device(value,"senderDevice")?,self.local_device,bytes(value,"opaque")?,Duration::from_secs(value["age"].as_u64().unwrap_or(0)));return Ok(());
        }
        let peer = text(value, "peer")?.to_owned();
        let id = call_id(value)?;
        let sender_device_id = device(value, "senderDevice")?;
        match text(value, "kind")? {
            "offer" => {
                let media = if value["video"].as_bool().unwrap_or(false) {
                    CallMediaType::Video
                } else {
                    CallMediaType::Audio
                };
                let offer = signaling::Offer::new(media, bytes(value, "opaque")?)?;
                self.accept_incoming = Some(id);
                self.manager.received_offer(
                    peer,
                    id,
                    signaling::ReceivedOffer {
                        offer,
                        age: Duration::from_secs(value["age"].as_u64().unwrap_or(0)),
                        sender_device_id,
                        receiver_device_id: self.local_device,
                        sender_identity_key: bytes(value, "remoteIdentity")?,
                        receiver_identity_key: bytes(value, "localIdentity")?,
                    },
                );
            }
            "answer" => self.manager.received_answer(
                peer,
                id,
                signaling::ReceivedAnswer {
                    answer: signaling::Answer::new(bytes(value, "opaque")?)?,
                    sender_device_id,
                    sender_identity_key: bytes(value, "remoteIdentity")?,
                    receiver_identity_key: bytes(value, "localIdentity")?,
                },
            ),
            "ice" => {
                let candidates = value["candidates"]
                    .as_array()
                    .context("Missing ICE candidates")?
                    .iter()
                    .map(|candidate| {
                        Ok(signaling::IceCandidate::new(STANDARD.decode(
                            candidate.as_str().context("Invalid ICE candidate")?,
                        )?))
                    })
                    .collect::<Result<Vec<_>>>()?;
                self.manager.received_ice(
                    peer,
                    id,
                    signaling::ReceivedIce {
                        ice: signaling::Ice { candidates },
                        sender_device_id,
                    },
                );
            }
            "hangup" => {
                let kind = signaling::HangupType::from_i32(
                    value["hangupType"].as_i64().unwrap_or(0) as i32,
                )
                .context("Invalid hangup")?;
                let device = value["hangupDevice"].as_u64().unwrap_or(0).try_into()?;
                self.manager.received_hangup(
                    peer,
                    id,
                    signaling::ReceivedHangup {
                        hangup: signaling::Hangup::from_type_and_device_id(kind, device),
                        sender_device_id,
                    },
                );
            }
            "busy" => {
                self.manager
                    .received_busy(peer, id, signaling::ReceivedBusy { sender_device_id })
            }
            _ => bail!("Unsupported call signal"),
        }
        Ok(())
    }
    fn group_members(&self)->Result<Vec<GroupMember>>{
        let config=self.group_config.as_ref().context("Missing group configuration")?;
        config["members"].as_array().context("Missing group members")?.iter().map(|member|Ok(GroupMember{user_id:bytes(member,"user")?,member_id:bytes(member,"member")?})).collect()
    }
    fn start_group(&mut self,video:bool,ring:bool)->Result<()> {
        let config=self.group_config.as_ref().context("Missing group configuration")?;
        self.manager.set_self_uuid(bytes(config,"self")?)?;
        let id=self.manager.create_group_call_client(CreateGroupCallParams{group_id:bytes(config,"id")?,sfu_url:text(config,"url")?.into(),hkdf_extra_info:Vec::new(),audio_levels_interval:None,dred_duration:0,svc_config:None,peer_connection_factory:Some(self.factory.clone()),outgoing_audio_track:self.audio.clone(),outgoing_video_track:self.video.clone(),incoming_video_sink:Some(Box::new(self.frames.clone()))})?;
        self.group=Some(id);self.group_should_ring=ring&&self.group_members()?.len()>1;self.manager.set_group_members(id,self.group_members()?);self.manager.set_membership_proof(id,bytes(config,"proof")?);self.manager.set_outgoing_video_muted(id,!video);self.manager.set_outgoing_audio_muted(id,false);self.manager.set_data_mode(id,DataMode::Low);self.manager.connect(id);self.manager.join(id);Ok(())
    }
    fn group_update(&mut self,update:GroupUpdate)->Result<()> {
        match update{
            GroupUpdate::RequestMembershipProof(id)=>{if let Some(config)=self.group_config.as_ref(){self.manager.set_membership_proof(id,bytes(config,"proof")?);}},
            GroupUpdate::RequestGroupMembers(id)=>self.manager.set_group_members(id,self.group_members()?),
            GroupUpdate::JoinStateChanged(id,state)=>{self.group_joined=matches!(state,group_call::JoinState::Joined(_));if self.group_joined&&self.group_should_ring{self.group_should_ring=false;self.manager.group_ring(id,None);}let state=if self.group_joined&&self.group_connected{"connected"}else{"connecting"};output(&json!({"event":"state","state":state}))?;},
            GroupUpdate::ConnectionStateChanged(_,state)=>{self.group_connected=matches!(state,group_call::ConnectionState::Connected);let state=if self.group_joined&&self.group_connected{"connected"}else{"connecting"};output(&json!({"event":"state","state":state}))?;},
            GroupUpdate::Ended(_,reason,_)=>output(&json!({"event":"state","state":"ended","reason":format!("{reason:?}")}))?,
            GroupUpdate::RemoteDeviceStatesChanged(id,devices)=>self.manager.request_video(id,devices.iter().take(4).map(|device|group_call::VideoRequest{demux_id:device.demux_id,width:320,height:240,framerate:Some(10)}).collect(),240),
            _=>{}
        }Ok(())
    }
    fn command(&mut self, value: &Value) -> Result<()> {
        match text(value, "command")? {
            "groupStart" => self.start_group(value["video"].as_bool().unwrap_or(false),value["ring"].as_bool().unwrap_or(false))?,
            "groupHttpResponse" => {let id=value["requestId"].as_u64().context("Missing request ID")? as u32;let status=value["status"].as_u64().unwrap_or(602) as u16;self.http.received_response(id,Some(http::Response{status:status.into(),body:bytes(value,"body")?}));},
            "start" => self.manager.create_outgoing_call(
                text(value, "peer")?.into(),
                if value["id"].is_string() {
                    call_id(value)?
                } else {
                    CallId::random()
                },
                if value["video"].as_bool().unwrap_or(true) {
                    CallMediaType::Video
                } else {
                    CallMediaType::Audio
                },
                self.local_device,
            ),
            "receive" => self.receive(value)?,
            "sent" => {
                if value["ok"].as_bool().unwrap_or(false) {
                    self.manager.message_sent(call_id(value)?);
                } else {
                    self.manager.message_send_failure(call_id(value)?);
                }
            }
            "hangup" => {if let Some(id)=self.group.take(){self.manager.leave(id);self.manager.disconnect(id);}else{self.manager.hangup();}},
            "microphone" => {
                let enabled = value["enabled"].as_bool().context("Missing microphone state")?;
                self.audio.set_enabled(enabled);
                if let Some(id)=self.group{self.manager.set_outgoing_audio_muted(id,!enabled);}else{self.manager.active_connection()?.update_sender_status(signaling::SenderStatus {audio_enabled:Some(enabled),..Default::default()})?;}
                output(&json!({"event":"control","kind":"microphone","enabled":enabled}))?;
            }
            "camera" => {
                let enabled = value["enabled"].as_bool().context("Missing camera state")?;
                self.video.set_enabled(enabled);
                if let Some(id)=self.group{self.manager.set_outgoing_video_muted(id,!enabled);}else{self.manager.active_connection()?.update_sender_status(signaling::SenderStatus {video_enabled:Some(enabled),..Default::default()})?;}
                output(&json!({"event":"control","kind":"camera","enabled":enabled}))?;
            }
            "frame" => {
                let width = value["width"].as_u64().unwrap_or(0);
                let height = value["height"].as_u64().unwrap_or(0);
                if width < 2
                    || height < 2
                    || width > 640
                    || height > 480
                    || width % 2 != 0
                    || height % 2 != 0
                {
                    bail!("Invalid camera frame dimensions");
                }
                let data = bytes(value, "data")?;
                if data.len() != (width * height * 3 / 2) as usize {
                    bail!("Invalid camera frame length");
                }
                self.source.push_frame(VideoFrame::copy_from_slice(
                    width as u32,
                    height as u32,
                    VideoPixelFormat::I420,
                    &data,
                ));
            }
            _ => bail!("Unsupported media command"),
        }
        Ok(())
    }
    fn state(&mut self, peer: String, id: CallId, state: CallState) -> Value {
        let reason = match &state {
            CallState::Ended(reason, _) => Some(format!("{reason:?}")),
            CallState::Rejected(reason) => Some(format!("{reason:?}")),
            _ => None,
        };
        let name = match &state {
            CallState::Incoming(_) | CallState::Outgoing(_) => {
                let config = CallConfig {
                    data_mode: DataMode::Low,
                    ..Default::default()
                };
                self.manager.proceed(id, self.context.clone(), config, None);
                "connecting"
            }
            CallState::Connected => "connected",
            CallState::Connecting => "connecting",
            CallState::Ringing if self.accept_incoming == Some(id) => {
                self.manager.accept_call(id);
                self.accept_incoming = None;
                "connecting"
            }
            CallState::Ringing => "ringing",
            CallState::Ended(_, _) | CallState::Rejected(_) | CallState::Concluded => "ended",
        };
        json!({"event":"state","peer":peer,"id":id.as_u64().to_string(),"state":name,"reason":reason})
    }
}
fn output(value: &Value) -> Result<()> {
    println!("{value}");
    std::io::stdout().flush()?;
    Ok(())
}
fn main() -> Result<()> {
    let (control, rx) = mpsc::channel();
    let (frames, video) = mpsc::sync_channel(2);
    let input = control.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if line.len() > 1024 * 1024 {
                continue;
            }
            if let Ok(value) = serde_json::from_str::<Value>(&line) {
                if input.send(Control::Input(value)).is_err() {
                    return;
                }
            }
        }
        let _ = input.send(Control::End);
    });
    let callbacks = CallCallbacks { control };
    let sink = FrameSink {
        frames,
        last: Arc::new(Mutex::new(None)),
    };
    let mut engine: Option<Engine> = None;
    loop {
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(Control::Input(value)) if value["command"] == "setup" && engine.is_none() => {
                engine = Some(Engine::new(&value, callbacks.clone(), sink.clone())?);
                output(&json!({"event":"ready"}))?;
            }
            Ok(Control::Input(value)) if value["command"] == "close" => break,
            Ok(Control::Input(value)) => {
                let result = engine
                    .as_mut()
                    .context("Media engine not set up")?
                    .command(&value);
                if result.is_err() {
                    output(
                        &json!({"event":"error","message":"Invalid or unsupported call command"}),
                    )?;
                }
            }
            Ok(Control::Signal(value)) => output(&value)?,
            Ok(Control::State { peer, id, state }) => {
                if let Some(engine) = &mut engine {
                    output(&engine.state(peer, id, state))?;
                }
            }
            Ok(Control::Group(update))=>{if let Some(engine)=&mut engine{engine.group_update(update)?;}},
            Ok(Control::End) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        while let Ok(frame) = video.try_recv() {
            output(&frame)?;
        }
    }
    if let Some(mut engine) = engine {
        if let Some(id)=engine.group.take(){engine.manager.leave(id);engine.manager.disconnect(id);}else{engine.manager.hangup();}
        engine.manager.close()?;
    }
    Ok(())
}
