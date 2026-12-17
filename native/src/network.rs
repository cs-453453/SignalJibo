// Copyright 2023-2026 Signal Messenger, LLC
// SPDX-License-Identifier: AGPL-3.0-only
//! Standalone connection using the same libsignal transport as Signal Desktop.
use std::{collections::HashMap, time::Duration};

use libsignal_net::{
    chat::{ChatConnection, server_requests::ProvisioningEvent},
    connect_state::{ConnectState, ConnectionResources, DefaultConnectorFactory, PreconnectingFactory, SUGGESTED_CONNECT_CONFIG},
    env::{PROD, StaticIpOrder, UserAgent, constants::CHAT_PROVISIONING_PATH},
    infra::{EnableDomainFronting, OverrideNagleAlgorithm, dns::DnsResolver, route::{DirectOrProxyMode, DirectOrProxyProvider}, utils::no_network_change_events},
};
use tokio::sync::mpsc;

/// Obtain a genuine provisioning address over Signal's authenticated TLS
/// transport, check URL generation, and release the address without displaying
/// the QR or requesting account credentials. Registration must be implemented
/// before we allow a phone to scan an address.
pub async fn probe() -> Result<(), &'static str> {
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
        resources, env.chat_domain_config.connect.service, route_provider, CHAT_PROVISIONING_PATH,
        &agent, env.chat_ws_config, None, "signaljibo-provisioning")).await
        .map_err(|_| "Signal connection timed out")?.map_err(|_| "Signal connection failed")?;
    let (sender, mut receiver) = mpsc::channel(2);
    let connection = ChatConnection::finish_connect(
        tokio::runtime::Handle::current(), pending, HashMap::new(), false,
        Box::new(move |event| {
            if let Ok(event) = ProvisioningEvent::try_from(event) {
                let _ = sender.try_send(event);
            }
        }));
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
