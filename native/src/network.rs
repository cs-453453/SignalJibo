// Copyright 2023-2026 Signal Messenger, LLC
// SPDX-License-Identifier: AGPL-3.0-only
//! Standalone connection using the same libsignal transport as Signal Desktop.
use std::{collections::HashMap, time::Duration};

use libsignal_net::{
    chat::{ChatConnection, ChatHeaders, Request, ws::ListenerEvent, server_requests::ProvisioningEvent},
    connect_state::{ConnectState, ConnectionResources, DefaultConnectorFactory, PreconnectingFactory, SUGGESTED_CONNECT_CONFIG},
    env::{PROD, StaticIpOrder, UserAgent, constants::{CHAT_PROVISIONING_PATH, CHAT_WEBSOCKET_PATH}},
    infra::{EnableDomainFronting, OverrideNagleAlgorithm, dns::DnsResolver, route::{DirectOrProxyMode, DirectOrProxyProvider}, utils::no_network_change_events},
};
use tokio::sync::mpsc;
use crate::{account_state::AccountState, provisioning::ProvisioningSession, registration::PreparedRegistration};

pub(crate) async fn connect(path: &'static str, listener: Box<dyn FnMut(ListenerEvent) + Send>, headers: Option<ChatHeaders>) -> Result<ChatConnection, &'static str> {
    let env = &PROD;
    let network = no_network_change_events();
    let dns = DnsResolver::new_with_static_fallback(env.static_fallback(StaticIpOrder::HARDCODED), &network);
    let route_provider = DirectOrProxyProvider {
        inner: env.chat_domain_config.connect.route_provider(EnableDomainFronting::No, OverrideNagleAlgorithm::UseSystemDefault),
        mode: DirectOrProxyMode::DirectOnly,
    };
    let connect = ConnectState::new_with_transport_connector(
        SUGGESTED_CONNECT_CONFIG, PreconnectingFactory::new(DefaultConnectorFactory, Duration::ZERO));
    let agent = UserAgent::with_libsignal_version("SignalJibo/0.1.2");
    let resources = ConnectionResources {
        connect_state: &connect,
        dns_resolver: &dns,
        network_change_event: &network,
        confirmation_header_name: env.chat_domain_config.connect.confirmation_header_name.map(http::HeaderName::from_static),
    };
    let pending = tokio::time::timeout(Duration::from_secs(15), ChatConnection::start_connect_with(
        resources, env.chat_domain_config.connect.service, route_provider, path,
        &agent, env.chat_ws_config, headers, "signaljibo-provisioning")).await
        .map_err(|_| "Signal connection timed out")?.map_err(|_| "Signal connection failed")?;
    Ok(ChatConnection::finish_connect(tokio::runtime::Handle::current(), pending, HashMap::new(), false, listener))
}

async fn provisioning_connection() -> Result<(ChatConnection, mpsc::Receiver<ProvisioningEvent>), &'static str> {
    let (sender, receiver) = mpsc::channel(8);
    let connection = connect(CHAT_PROVISIONING_PATH, Box::new(move |event| {
        if let Ok(event) = ProvisioningEvent::try_from(event) { let _ = sender.try_send(event); }
    }), None).await?;
    Ok((connection, receiver))
}

/// Obtain a real provisioning address without displaying the QR or requesting credentials.
pub async fn probe() -> Result<(), &'static str> {
    let (connection, mut receiver) = provisioning_connection().await?;
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(event) = receiver.recv().await {
            match event {
                ProvisioningEvent::ReceivedAddress { address, send_ack } => {
                    let session = crate::provisioning::ProvisioningSession::new();
                    session.link_url(&address)?;
                    send_ack(http::StatusCode::OK).map_err(|_| "Could not acknowledge Signal address")?;
                    return Ok(());
                }
                ProvisioningEvent::ReceivedEnvelope { send_ack, .. } => {
                    let _ = send_ack(http::StatusCode::BAD_REQUEST);
                    return Err("Unexpected provisioning envelope");
                }
                ProvisioningEvent::Stopped(_) => return Err("Signal disconnected"),
                ProvisioningEvent::ServerTimestamp(_) => {}
            }
        }
        Err("Signal connection closed")
    }).await.unwrap_or(Err("Signal address timed out"));
    connection.disconnect().await;
    result
}

/// Display a short-lived link QR and accept exactly one authenticated envelope.
/// Caller is responsible for displaying the experimental linking notice.
pub async fn link(store: &AccountState, emit: impl Fn(serde_json::Value)) -> Result<(), &'static str> {
    if store.status() != "unlinked" { return Err("Existing registration requires review"); }
    for _ in 0..6 {
        let (connection, mut receiver) = provisioning_connection().await?;
        let mut session = Some(ProvisioningSession::new());
        let mut displayed = false;
        let result = tokio::time::timeout(Duration::from_secs(45), async {
            while let Some(event) = receiver.recv().await {
                match event {
                    ProvisioningEvent::ReceivedAddress { address, send_ack } if !displayed => {
                        let url = session.as_ref().ok_or("Provisioning session unavailable")?.link_url(&address)?;
                        send_ack(http::StatusCode::OK).map_err(|_| "Could not acknowledge address")?;
                        emit(serde_json::json!({"event":"qr","url":url}));
                        displayed = true;
                    }
                    ProvisioningEvent::ReceivedEnvelope { envelope, send_ack } if displayed => {
                        let result = session.take().ok_or("Duplicate provisioning envelope")?.decrypt(&envelope);
                        match result {
                            Ok(message) => {
                                let prepared = PreparedRegistration::prepare(message)?;
                                send_ack(http::StatusCode::OK).map_err(|_| "Could not acknowledge envelope")?;
                                return Ok(prepared);
                            }
                            Err(error) => { let _ = send_ack(http::StatusCode::BAD_REQUEST); return Err(error); }
                        }
                    }
                    ProvisioningEvent::ReceivedAddress { send_ack, .. } | ProvisioningEvent::ReceivedEnvelope { send_ack, .. } => {
                        let _ = send_ack(http::StatusCode::BAD_REQUEST);
                        return Err("Unexpected provisioning event");
                    }
                    ProvisioningEvent::Stopped(_) => return Err("Signal disconnected"),
                    ProvisioningEvent::ServerTimestamp(_) => {}
                }
            }
            Err("Signal connection ended")
        }).await;
        connection.disconnect().await;
        emit(serde_json::json!({"event":"waiting"}));
        match result {
            Ok(Ok(prepared)) => {
                emit(serde_json::json!({"event":"registering"}));
                return submit_registration(store, prepared).await;
            }
            Ok(Err(error)) => return Err(error),
            Err(_) => continue,
        }
    }
    Err("Link code expired. Please try again")
}

/// Signal Desktop uses the unauthenticated chat websocket with the new account
/// password in a per-request Basic authorization header for this endpoint.
async fn submit_registration(store: &AccountState, prepared: PreparedRegistration) -> Result<(), &'static str> {
    let body = serde_json::to_vec(&prepared.upload_request()?).map_err(|_| "Could not encode registration request")?;
    let authorization = http::HeaderValue::from_str(&prepared.authorization()).map_err(|_| "Invalid account credentials")?;
    let connection = connect(CHAT_WEBSOCKET_PATH, Box::new(|_| {}), None).await?;
    // Persist the generated private prekeys before sending any request. A timeout
    // after the server accepts the device must never cause silent credential loss.
    if let Err(error) = store.begin(&prepared.private_state(None)?) {
        connection.disconnect().await;
        return Err(error);
    }
    let request = Request { method: http::Method::PUT, path: http::uri::PathAndQuery::from_static("/v1/devices/link"),
        headers: http::HeaderMap::from_iter([
            (http::header::AUTHORIZATION, authorization),
            (http::header::CONTENT_TYPE, http::HeaderValue::from_static("application/json; charset=utf-8")),
            (http::HeaderName::from_static("x-signal-agent"), http::HeaderValue::from_static("OWD")),
        ]), body: Some(body.into()) };
    let response = connection.send(request, Duration::from_secs(20)).await;
    connection.disconnect().await;
    let response = response.map_err(|_| "Link result unknown. Check Linked Devices on your phone")?;
    if !response.status.is_success() {
        // Only a definite validation/authorization rejection is safe to discard.
        if matches!(response.status.as_u16(), 400 | 401 | 403 | 404 | 422) { store.rejected()?; }
        return Err("Signal rejected linking. Check Linked Devices on your phone");
    }
    let id = prepared.validate_response(response.body.as_deref().ok_or("Missing registration response")?)?;
    store.complete(&prepared.private_state(Some(id))?)?;
    Ok(())
}
