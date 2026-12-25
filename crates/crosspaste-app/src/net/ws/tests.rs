use std::collections::VecDeque;

use axum::body::Bytes;
use axum::http::StatusCode;
use crosspaste_storage::sync::sync_state;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::Instant;

use super::*;
use crate::sync::paste_pull_service::PastePullService;
use crate::sync::paste_receive::bind_peer;
use crate::sync::paste_sync_service::PasteSyncService;
use crate::sync::sync_event::SyncEvent;
use crate::sync::test_support::{Callback, Device, LOOPBACK, host, serve, wait_until};

pub(super) fn connector(device: &Device) -> WsClientConnector {
    WsClientConnector::new(
        device.app_info.clone(),
        device.secure_store.clone(),
        Arc::default(),
    )
}

async fn dial(port: u16, query: &str) -> ClientSocket {
    let tcp = tokio::net::TcpStream::connect((LOOPBACK, port))
        .await
        .unwrap();
    tokio_tungstenite::client_async(
        format!("ws://{LOOPBACK}:{port}{PATH}?{query}"),
        ClientStream::Plain(tcp),
    )
    .await
    .unwrap()
    .0
}

async fn expect_close(socket: &mut impl Socket, code: u16) {
    timeout(Duration::from_secs(8), async {
        loop {
            match socket.receive().await.unwrap() {
                Some(Message::Close(Some(frame))) => {
                    assert_eq!(frame.code, code);
                    return;
                }
                None => panic!("expected WebSocket close code {code}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
}

async fn authenticate(
    socket: &mut ClientSocket,
    client: &WsClientConnector,
    peer: &str,
) -> WsAuthenticationContext {
    let processor = client.secure_store.get_message_processor(peer).unwrap();
    let (session_id, _) = client
        .authenticate_server(socket, peer, &processor)
        .await
        .unwrap();
    WsAuthenticationContext::new(
        session_id,
        client.app.app_instance_id.clone(),
        peer.into(),
        processor,
    )
}

async fn heartbeat_round_trip(socket: &mut ClientSocket, auth: &mut WsAuthenticationContext) {
    send_heartbeat(socket, auth, message_type::HEARTBEAT)
        .await
        .unwrap();
    let (header, payload) = read_envelope(socket, 1).await.unwrap().unwrap();
    assert_eq!(header.kind, message_type::HEARTBEAT_ACK);
    assert!(auth.verify(&header, &payload));
}

#[tokio::test]
async fn acceptor_waits_for_the_clients_first_application_heartbeat() {
    let client = Device::new("client");
    let server = Device::new("server");
    client.pair(&server);
    let server = connector(&server);
    let client = connector(&client);
    let listening = serve(ws_routing(server.clone())).await;
    let mut socket = dial(
        listening.port,
        "appInstanceId=client&targetAppInstanceId=server&authVersion=1",
    )
    .await;
    let mut auth = authenticate(&mut socket, &client, "server").await;

    // An extension can take longer than the initiator's ACK deadline to send
    // its first heartbeat. It has no obligation to answer an unsolicited one.
    assert!(
        timeout(
            HEARTBEAT_TIMEOUT + Duration::from_millis(100),
            socket.receive()
        )
        .await
        .is_err()
    );
    heartbeat_round_trip(&mut socket, &mut auth).await;
    server.sessions.stop().await;
}

#[tokio::test]
async fn replacement_survives_the_previous_connection_closing_and_stops_cleanly() {
    let client = Device::new("client");
    let server = Device::new("server");
    client.pair(&server);
    let server = connector(&server);
    let client = connector(&client);
    let listening = serve(ws_routing(server.clone())).await;
    let query = "appInstanceId=client&targetAppInstanceId=server&authVersion=1";

    let mut old = dial(listening.port, query).await;
    let mut auth = authenticate(&mut old, &client, "server").await;
    heartbeat_round_trip(&mut old, &mut auth).await;
    assert!(server.sessions.is_connected("client"));

    let mut new = dial(listening.port, query).await;
    let mut auth = authenticate(&mut new, &client, "server").await;
    expect_close(&mut old, close_code::NORMAL).await;
    heartbeat_round_trip(&mut new, &mut auth).await;
    assert!(server.sessions.is_connected("client"));

    // Stop cancels a pending handshake as well as the current authenticated session.
    let mut pending = dial(listening.port, query).await;
    let _: WsAuthChallenge = read_auth(&mut pending, message_type::AUTH_CHALLENGE)
        .await
        .unwrap();
    timeout(Duration::from_secs(1), server.sessions.stop())
        .await
        .unwrap();
    expect_close(&mut new, close_code::NORMAL).await;
    expect_close(&mut pending, close_code::NORMAL).await;
    assert!(!server.sessions.is_connected("client"));
    let mut late = dial(listening.port, query).await;
    expect_close(&mut late, close_code::POLICY).await;
}

#[tokio::test]
async fn both_connectors_authenticate_and_close_the_session_on_disconnect() {
    let client = Device::new("client");
    let server = Device::new("server");
    client.pair(&server);
    let server = connector(&server);
    let client = connector(&client);
    let server_listening = serve(ws_routing(server.clone())).await;
    let client_listening = serve(ws_routing(client.clone())).await;
    let platform = crate::platform_utils::platform();
    let ((), ()) = tokio::join!(
        async {
            let address = HostAndPort::new(LOOPBACK, server_listening.port);
            client.connect_after_heartbeat("server", platform, address.clone());
            client.connect_after_heartbeat("server", platform, address);
        },
        async {
            server.connect_after_heartbeat(
                "client",
                platform,
                HostAndPort::new(LOOPBACK, client_listening.port),
            );
        },
    );

    wait_until(|| client.sessions.is_connected("server") && server.sessions.is_connected("client"))
        .await;
    assert_eq!(client.sessions.connection_counts(), (1, 1));
    assert_eq!(server.sessions.connection_counts(), (1, 0));
    client.sessions.stop().await;
    wait_until(|| !server.sessions.is_connected("client")).await;
    server.sessions.stop().await;
}

#[tokio::test]
async fn outbound_can_retry_after_upgrade_and_authentication_failures() {
    let client = Device::new("client");
    let server = Device::new("server");
    let wrong_keys = Device::new("server");
    client.pair(&server);
    wrong_keys.trust(client.id(), &client);
    let client = connector(&client);
    let unupgradable = serve(Router::new()).await;
    let wrong_keys = serve(ws_routing(connector(&wrong_keys))).await;

    for port in [unupgradable.port, wrong_keys.port] {
        client.connect_in_background("server", HostAndPort::new(LOOPBACK, port));
        wait_until(|| client.sessions.connection_counts() == (0, 0)).await;
        assert!(!client.sessions.is_connected("server"));
    }

    let server = connector(&server);
    let listening = serve(ws_routing(server.clone())).await;
    client.connect_in_background("server", HostAndPort::new(LOOPBACK, listening.port));
    wait_until(|| client.sessions.is_connected("server")).await;
    client.sessions.stop().await;
    server.sessions.stop().await;
}

#[tokio::test]
async fn stop_cancels_an_outbound_upgrade_waiting_for_an_http_response() {
    let client = Device::new("client");
    let server = Device::new("server");
    client.pair(&server);
    let client = connector(&client);
    let listener = tokio::net::TcpListener::bind((LOOPBACK, 0)).await.unwrap();
    let address = HostAndPort::new(LOOPBACK, listener.local_addr().unwrap().port());
    client.connect_in_background("server", address.clone());

    let (mut tcp, _) = timeout(Duration::from_secs(2), listener.accept())
        .await
        .unwrap()
        .unwrap();
    // Leave the upgrade unanswered after the request reaches the peer.
    assert!(tcp.read_u8().await.is_ok());
    assert_eq!(client.sessions.connection_counts(), (1, 1));
    timeout(Duration::from_secs(1), client.sessions.stop())
        .await
        .unwrap();
    assert_eq!(client.sessions.connection_counts(), (0, 0));
    timeout(Duration::from_secs(1), tcp.read_to_end(&mut Vec::new()))
        .await
        .unwrap()
        .unwrap();
    client.connect_in_background("server", address);
    assert_eq!(client.sessions.connection_counts(), (0, 0));
}

#[tokio::test(start_paused = true)]
async fn keepalive_requires_the_matching_pong_and_times_out_a_silent_peer() {
    use super::frames::{PING_INTERVAL, PONG_TIMEOUT};

    struct ControlSocket {
        incoming: tokio::sync::mpsc::UnboundedReceiver<Message>,
        sent: tokio::sync::mpsc::UnboundedSender<Message>,
    }
    impl Socket for ControlSocket {
        async fn receive(&mut self) -> Result<Option<Message>> {
            Ok(self.incoming.recv().await)
        }

        async fn send(&mut self, message: Message) -> Result<()> {
            self.sent.send(message).unwrap();
            Ok(())
        }
    }

    let (incoming, messages) = tokio::sync::mpsc::unbounded_channel();
    let (sent, mut outgoing) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        let mut socket = ControlSocket {
            incoming: messages,
            sent,
        };
        KeepAlive::new(&mut socket).receive().await
    });
    let started = Instant::now();
    let Message::Ping(first) = outgoing.recv().await.unwrap() else {
        panic!("expected ping")
    };
    assert_eq!(started.elapsed(), PING_INTERVAL);
    incoming.send(Message::Pong(first)).unwrap();
    let Message::Ping(second) = outgoing.recv().await.unwrap() else {
        panic!("expected ping")
    };
    assert_eq!(started.elapsed(), PING_INTERVAL * 2);
    let mut wrong = second.to_vec();
    wrong[0] ^= 1;
    incoming.send(Message::Pong(Bytes::from(wrong))).unwrap();
    assert!(matches!(
        task.await.unwrap(),
        Err(WsError::KeepAliveTimeout)
    ));
    assert_eq!(started.elapsed(), PING_INTERVAL * 2 + PONG_TIMEOUT);
}

#[tokio::test(start_paused = true)]
async fn probe_all_sends_immediate_ping_and_closes_silent_session() {
    use super::frames::{PING_INTERVAL, PONG_TIMEOUT};

    struct ControlSocket {
        incoming: tokio::sync::mpsc::UnboundedReceiver<Message>,
        sent: tokio::sync::mpsc::UnboundedSender<Message>,
    }
    impl Socket for ControlSocket {
        async fn receive(&mut self) -> Result<Option<Message>> {
            Ok(self.incoming.recv().await)
        }

        async fn send(&mut self, message: Message) -> Result<()> {
            self.sent.send(message).unwrap();
            Ok(())
        }
    }

    let local = Device::new("local");
    let peer = Device::new("peer");
    local.pair(&peer);
    let client = connector(&local);
    let processor = local.secure_store.get_message_processor(peer.id()).unwrap();
    let (connection, _stopped) = client.sessions.reserve(peer.id().to_owned(), true).unwrap();
    let mut changes = client.sessions.subscribe();

    let (incoming, messages) = tokio::sync::mpsc::unbounded_channel();
    let (sent, mut outgoing) = tokio::sync::mpsc::unbounded_channel();
    let client_for_task = client.clone();
    let peer_id = peer.id().to_owned();
    let session_task = tokio::spawn(async move {
        let mut socket = ControlSocket {
            incoming: messages,
            sent,
        };
        let mut auth = WsAuthenticationContext::new(
            "wake-probe-session".into(),
            local.id().to_owned(),
            peer_id.clone(),
            processor,
        );
        let result = client_for_task
            .run_session(
                &mut socket,
                &peer_id,
                &connection,
                &mut auth,
                SessionStart {
                    capabilities: SessionCapabilities::default(),
                    is_tls: false,
                    direction: SessionDirection::Outbound,
                    replace_existing: true,
                    buffered: Vec::new(),
                },
            )
            .await;
        drop(connection);
        result
    });

    // Wait until the session is registered.
    match changes.recv().await.unwrap() {
        SessionChange::Opened(id) => assert_eq!(id, peer.id()),
        SessionChange::Closed(_) => panic!("expected session opened"),
    }
    assert!(client.sessions.is_connected(peer.id()));

    // Triggering wake probe sends a Ping immediately, well before the 30s PING_INTERVAL.
    let started = Instant::now();
    client.sessions.probe_all();
    let Message::Ping(first) = outgoing.recv().await.unwrap() else {
        panic!("expected immediate ping after probe_all");
    };
    assert!(started.elapsed() < PING_INTERVAL);

    // Repeated probe_all while awaiting pong must not kill a live session or duplicate the ping.
    client.sessions.probe_all();
    tokio::task::yield_now().await;
    assert!(outgoing.try_recv().is_err());

    // Answering with matching Pong keeps the session alive.
    incoming.send(Message::Pong(first)).unwrap();
    tokio::task::yield_now().await;
    assert!(client.sessions.is_connected(peer.id()));

    // A second wake probe with an unresponsive peer times out after PONG_TIMEOUT and closes.
    let second_probe_at = Instant::now();
    client.sessions.probe_all();
    let Message::Ping(_second) = outgoing.recv().await.unwrap() else {
        panic!("expected second immediate ping");
    };
    assert!(second_probe_at.elapsed() < Duration::from_secs(1));

    let err = session_task.await.unwrap();
    assert!(matches!(err, Err(WsError::KeepAliveTimeout)));
    assert_eq!(second_probe_at.elapsed(), PONG_TIMEOUT);
    assert!(!client.sessions.is_connected(peer.id()));
    match changes.recv().await.unwrap() {
        SessionChange::Closed(id) => assert_eq!(id, peer.id()),
        SessionChange::Opened(_) => panic!("expected session closed"),
    }
}

#[tokio::test(start_paused = true)]
async fn probe_all_during_buffered_startup_reply_is_not_lost() {
    use super::frames::PONG_TIMEOUT;

    struct GatedSocket {
        incoming: tokio::sync::mpsc::UnboundedReceiver<Message>,
        sent: tokio::sync::mpsc::UnboundedSender<Message>,
        first_send_gate: Option<oneshot::Receiver<()>>,
        first_send_entered: Option<oneshot::Sender<()>>,
    }
    impl Socket for GatedSocket {
        async fn receive(&mut self) -> Result<Option<Message>> {
            Ok(self.incoming.recv().await)
        }

        async fn send(&mut self, message: Message) -> Result<()> {
            if let Some(entered) = self.first_send_entered.take() {
                let _ = entered.send(());
            }
            if let Some(gate) = self.first_send_gate.take() {
                let _ = gate.await;
            }
            self.sent.send(message).unwrap();
            Ok(())
        }
    }

    let local = Device::new("local-buf");
    let peer = Device::new("peer-buf");
    local.pair(&peer);
    let client = connector(&local);
    let processor = local.secure_store.get_message_processor(peer.id()).unwrap();
    let (connection, _stopped) = client.sessions.reserve(peer.id().to_owned(), true).unwrap();
    let mut changes = client.sessions.subscribe();

    let (_incoming, messages) = tokio::sync::mpsc::unbounded_channel();
    let (sent, mut outgoing) = tokio::sync::mpsc::unbounded_channel();
    let (enter_tx, enter_rx) = oneshot::channel();
    let (gate_tx, gate_rx) = oneshot::channel();
    let client_for_task = client.clone();
    let peer_id = peer.id().to_owned();
    let session_task = tokio::spawn(async move {
        let mut socket = GatedSocket {
            incoming: messages,
            sent,
            first_send_gate: Some(gate_rx),
            first_send_entered: Some(enter_tx),
        };
        let mut auth = WsAuthenticationContext::new(
            "wake-buffered-session".into(),
            local.id().to_owned(),
            peer_id.clone(),
            processor,
        );
        let result = client_for_task
            .run_session(
                &mut socket,
                &peer_id,
                &connection,
                &mut auth,
                SessionStart {
                    capabilities: SessionCapabilities::default(),
                    is_tls: false,
                    direction: SessionDirection::Outbound,
                    replace_existing: true,
                    buffered: vec![(WsEnvelopeHeader::new(message_type::HEARTBEAT), Vec::new())],
                },
            )
            .await;
        drop(connection);
        result
    });

    match changes.recv().await.unwrap() {
        SessionChange::Opened(id) => assert_eq!(id, peer.id()),
        SessionChange::Closed(_) => panic!("expected session opened"),
    }
    // Wait until run_session is paused while sending the buffered heartbeat reply.
    enter_rx.await.unwrap();

    // Wake happens before run_session enters its main select loop.
    client.sessions.probe_all();
    let _ = gate_tx.send(());

    // Drain the buffered heartbeat_ack text frame, then confirm the wake Ping arrives promptly.
    let Message::Text(_) = outgoing.recv().await.unwrap() else {
        panic!("expected buffered heartbeat_ack frame");
    };
    let after_ack = Instant::now();
    let Message::Ping(_) = outgoing.recv().await.unwrap() else {
        panic!("expected wake ping immediately after buffered reply");
    };
    assert!(after_ack.elapsed() < Duration::from_secs(1));

    let err = session_task.await.unwrap();
    assert!(matches!(err, Err(WsError::KeepAliveTimeout)));
    assert_eq!(after_ack.elapsed(), PONG_TIMEOUT);
}

#[tokio::test]
async fn inbound_rejects_unpaired_identity_wrong_target_and_legacy_loopback() {
    let client = Device::new("client");
    let server = Device::new("server");
    client.pair(&server);
    let server = connector(&server);
    let listening = serve(ws_routing(server.clone())).await;
    for query in [
        "appInstanceId=stranger&targetAppInstanceId=server&authVersion=1",
        "appInstanceId=client&targetAppInstanceId=wrong&authVersion=1",
        "appInstanceId=client&targetAppInstanceId=server",
        "appInstanceId=client&targetAppInstanceId=server&authVersion=2",
        "targetAppInstanceId=server&authVersion=1",
    ] {
        let mut socket = dial(listening.port, query).await;
        expect_close(&mut socket, close_code::POLICY).await;
    }
    assert!(!server.sessions.is_connected("client"));
}

#[tokio::test]
async fn wrong_proof_and_missing_proof_cannot_replace_a_valid_connection() {
    let client = Device::new("client");
    let server = Device::new("server");
    client.pair(&server);
    let server = connector(&server);
    let client = connector(&client);
    let listening = serve(ws_routing(server.clone())).await;
    let query = "appInstanceId=client&targetAppInstanceId=server&authVersion=1";
    let mut valid = dial(listening.port, query).await;
    let mut auth = authenticate(&mut valid, &client, "server").await;

    let mut forged = dial(listening.port, query).await;
    let _: WsAuthChallenge = read_auth(&mut forged, message_type::AUTH_CHALLENGE)
        .await
        .unwrap();
    let proof = WsAuthProof {
        authentication_code: vec![0; 32],
        pairing_version: Some(3),
        capabilities: Vec::new(),
    };
    write_auth(&mut forged, message_type::AUTH_PROOF, &proof)
        .await
        .unwrap();
    expect_close(&mut forged, close_code::POLICY).await;

    let mut stalled = dial(listening.port, query).await;
    let _: WsAuthChallenge = read_auth(&mut stalled, message_type::AUTH_CHALLENGE)
        .await
        .unwrap();
    let started = Instant::now();
    expect_close(&mut stalled, close_code::POLICY).await;
    assert!(started.elapsed() >= AUTH_TIMEOUT - Duration::from_millis(250));

    heartbeat_round_trip(&mut valid, &mut auth).await;
    server.sessions.stop().await;
}

#[tokio::test]
async fn rejects_tampering_replays_and_out_of_order_authenticated_messages() {
    let client = Device::new("client");
    let server = Device::new("server");
    client.pair(&server);
    let server = connector(&server);
    let client = connector(&client);
    let listening = serve(ws_routing(server.clone())).await;
    for failure in ["tamper", "replay", "out of order", "wrong session"] {
        let mut socket = dial(
            listening.port,
            "appInstanceId=client&targetAppInstanceId=server&authVersion=1",
        )
        .await;
        let mut auth = authenticate(&mut socket, &client, "server").await;
        let mut header = WsEnvelopeHeader::new(message_type::HEARTBEAT);
        let mut payload = b"authenticated bytes".to_vec();
        assert!(auth.sign(&mut header, &payload));
        match failure {
            "tamper" => payload[0] ^= 1,
            "replay" => {
                write_envelope(&mut socket, header.clone(), payload.clone(), false)
                    .await
                    .unwrap();
                let (ack, bytes) = read_envelope(&mut socket, 1).await.unwrap().unwrap();
                assert_eq!(ack.kind, message_type::HEARTBEAT_ACK);
                assert!(auth.verify(&ack, &bytes));
            }
            "out of order" => assert!(auth.sign(&mut header, &payload)),
            "wrong session" => header.auth_session_id = Some("other".into()),
            _ => unreachable!(),
        }
        write_envelope(&mut socket, header, payload, false)
            .await
            .unwrap();
        expect_close(&mut socket, close_code::POLICY).await;
        wait_until(|| !server.sessions.is_connected("client")).await;
    }
}

#[tokio::test]
async fn rejects_oversized_frame_and_invalid_chunk_counts() {
    let client = Device::new("client");
    let server = Device::new("server");
    client.pair(&server);
    let server = connector(&server);
    let client = connector(&client);
    let listening = serve(ws_routing(server)).await;
    let query = "appInstanceId=client&targetAppInstanceId=server&authVersion=1";

    let mut socket = dial(listening.port, query).await;
    authenticate(&mut socket, &client, "server").await;
    // The receiver can reject from the declared frame length, before the payload
    // is sent. Write the header alone so a TCP reset during upload cannot hide the close.
    let ClientStream::Plain(stream) = socket.get_mut() else {
        panic!("loopback uses plain WebSocket");
    };
    let mut frame = vec![0x82, 0xff]; // final binary frame, masked, 64-bit length
    frame.extend_from_slice(&((FRAME_LIMIT + 1) as u64).to_be_bytes());
    frame.extend_from_slice(&[1, 2, 3, 4]);
    stream.write_all(&frame).await.unwrap();
    expect_close(&mut socket, close_code::SIZE).await;

    for count in [-1, 0, WS_MAX_PAYLOAD_CHUNK_COUNT + 1] {
        let mut socket = dial(listening.port, query).await;
        authenticate(&mut socket, &client, "server").await;
        let mut header = WsEnvelopeHeader::new(message_type::HEARTBEAT);
        header.has_payload = true;
        header.payload_chunk_count = count;
        let text = serde_json::to_string(&header).unwrap();
        socket.send(Message::Text(text.into())).await.unwrap();
        expect_close(&mut socket, close_code::PROTOCOL).await;
    }
}

#[derive(Default)]
pub(super) struct TestSocket(VecDeque<Message>);

impl Socket for TestSocket {
    async fn receive(&mut self) -> Result<Option<Message>> {
        Ok(self.0.pop_front())
    }

    async fn send(&mut self, message: Message) -> Result<()> {
        self.0.push_back(message);
        Ok(())
    }
}

#[tokio::test]
async fn chunked_envelopes_round_trip_and_reject_a_missing_binary_chunk() {
    let header = WsEnvelopeHeader::new(message_type::PASTE_PUSH);
    let mut payload = vec![42; FRAME_LIMIT + 3];
    payload[FRAME_LIMIT..].copy_from_slice(b"end");
    let mut socket = TestSocket::default();
    assert!(matches!(
        write_envelope(&mut socket, header.clone(), payload.clone(), false).await,
        Err(WsError::TooLarge)
    ));
    assert!(socket.0.is_empty());

    write_envelope(&mut socket, header.clone(), payload.clone(), true)
        .await
        .unwrap();
    socket.0.insert(2, Message::Ping(Bytes::new()));
    let (read, actual) = read_envelope(&mut socket, WS_MAX_PAYLOAD_CHUNK_COUNT)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(read.payload_chunk_count, 2);
    assert_eq!(actual, payload);

    write_envelope(&mut socket, header, payload, true)
        .await
        .unwrap();
    socket.0.pop_back();
    assert!(matches!(
        read_envelope(&mut socket, WS_MAX_PAYLOAD_CHUNK_COUNT).await,
        Err(WsError::Malformed("expected a WebSocket binary chunk"))
    ));
}

#[tokio::test]
async fn a_peer_without_websocket_stays_connected_and_serves_http() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crosspaste_core::paste::{PasteData, paste_state};
    use crosspaste_storage::{paste::SqlPasteDao, path::UserDataPathProvider};

    use crate::config::PasteSyncConfig;
    use crate::net::client_api::pull::PullClientApi;
    use crate::net::paste_client::PasteClient;
    use crate::routing::pull::{PullRouting, pull_routing};

    let client = Device::new("client");
    let server = Device::new("server");
    client.pair(&server);
    server.know_as(client.id(), 1, Vec::new(), sync_state::DISCONNECTED, None);
    let manager = server.sync_manager();
    manager.start();
    wait_until(|| manager.get_sync_handler(client.id()).is_some()).await;
    let dao = Arc::new(SqlPasteDao::new(
        server.app_info.clone(),
        server.database.clone(),
        Arc::new(UserDataPathProvider::new("unused".into())),
    ));
    let id = dao
        .create_paste_data(
            &PasteData {
                app_instance_id: server.id().into(),
                paste_state: paste_state::LOADED,
                ..PasteData::default()
            },
            None,
        )
        .unwrap();
    let pull = pull_routing(Arc::new(PullRouting::new(
        server.id().into(),
        dao,
        manager.clone(),
        PasteSyncConfig::default(),
    )));
    let attempts = Arc::new(AtomicUsize::new(0));
    let count = attempts.clone();
    let routes = pull.fallback(move || {
        let count = count.clone();
        async move {
            count.fetch_add(1, Ordering::SeqCst);
            StatusCode::NOT_FOUND
        }
    });
    let served = server.serve_routes(manager.clone(), routes).await;
    client.know(
        &server,
        served.port,
        vec![host(LOOPBACK, 0)],
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    let resolver = client.resolver();
    for _ in 0..2 {
        resolver
            .emit_event(SyncEvent::ForceResolve {
                sync_runtime_info: client.stored(server.id()),
                callback: Callback::new().manual(),
            })
            .await;
        wait_until(|| attempts.load(Ordering::SeqCst) > 0).await;
        assert_eq!(client.state_of(server.id()), sync_state::CONNECTED);
    }
    let client_api = PullClientApi::new(
        Arc::new(PasteClient::new(
            client.id().into(),
            client.secure_store.clone(),
        )),
        true,
    );
    let address = HostAndPort::new(LOOPBACK, served.port);
    let records = client_api
        .pull_paste_batch(server.id(), &address, Some(0), 50)
        .await
        .unwrap();
    assert_eq!(
        records.iter().map(|record| record.id).collect::<Vec<_>>(),
        [id]
    );
    manager.stop();
}

fn text_paste(id: i64, value: &str) -> PasteData {
    use crosspaste_core::paste::{PasteItem, PasteType, create};

    let item = create::text(Vec::new(), value.into(), None);
    PasteData {
        id,
        app_instance_id: "claimed-source".into(),
        hash: item.hash.clone(),
        size: item.size,
        paste_type: PasteType::TEXT.code,
        paste_appear_item: Some(PasteItem::Text(item)),
        ..PasteData::default()
    }
}

fn paste_service(
    device: &Device,
    connector: &WsClientConnector,
    enable_clipboard_relay: bool,
) -> (
    Arc<PasteSyncService>,
    Arc<crosspaste_storage::paste::SqlPasteDao>,
    mpsc::UnboundedReceiver<crate::sync::paste_sync_service::SyncJob>,
) {
    use crosspaste_storage::{paste::SqlPasteDao, path::UserDataPathProvider};

    let dao = Arc::new(SqlPasteDao::new(
        device.app_info.clone(),
        device.database.clone(),
        Arc::new(UserDataPathProvider::new("unused".into())),
    ));
    let (service, queue) = PasteSyncService::new(
        device.id().into(),
        dao.clone(),
        device.dao.clone(),
        Arc::new(crate::net::paste_client::PasteClient::new(
            device.id().into(),
            device.secure_store.clone(),
        )),
        connector.sessions.clone(),
        &{
            let mut cfg = crate::config::AppConfig::default();
            cfg.sync.enable_encrypt_sync = true;
            cfg.sync.enable_clipboard_relay = enable_clipboard_relay;
            cfg
        },
    );
    (Arc::new(service), dao, queue)
}

async fn raw_paste(
    socket: &mut ClientSocket,
    auth: &mut WsAuthenticationContext,
    paste: &PasteData,
    request_id: Option<&str>,
) {
    let mut header = WsEnvelopeHeader::new(message_type::PASTE_PUSH);
    header.request_id = request_id.map(str::to_owned);
    send_envelope(
        socket,
        auth,
        header,
        serde_json::to_vec(paste).unwrap(),
        true,
    )
    .await
    .unwrap();
}

async fn verified_reply(
    socket: &mut ClientSocket,
    auth: &mut WsAuthenticationContext,
    expected: &str,
    request_id: &str,
) -> Vec<u8> {
    let (header, payload) = timeout(
        Duration::from_secs(5),
        read_envelope(socket, WS_MAX_PAYLOAD_CHUNK_COUNT),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    assert!(auth.verify(&header, &payload));
    assert_eq!(header.kind, expected);
    assert_eq!(header.request_id.as_deref(), Some(request_id));
    payload
}

#[tokio::test]
async fn encrypted_multichunk_delivery_and_ack_in_both_directions() {
    let a = Device::new("a");
    let b = Device::new("b");
    a.pair(&b);
    a.know(&b, 0, Vec::new(), sync_state::CONNECTED, None);
    b.know(&a, 0, Vec::new(), sync_state::CONNECTED, None);
    let a_ws = connector(&a);
    let b_ws = connector(&b);
    let (a_service, a_dao, mut a_relay) = paste_service(&a, &a_ws, false);
    let (b_service, b_dao, mut b_relay) = paste_service(&b, &b_ws, false);
    let a_ws = a_ws.with_paste_sync(a_service.clone());
    let b_ws = b_ws.with_paste_sync(b_service.clone());
    let server = serve(ws_routing(b_ws.clone())).await;
    a_ws.connect_in_background(b.id(), HostAndPort::new(LOOPBACK, server.port));
    wait_until(|| a_ws.sessions.is_connected(b.id())).await;

    let a_text = text_paste(0, &"a".repeat(FRAME_LIMIT + 64));
    let b_text = text_paste(0, &"b".repeat(FRAME_LIMIT + 64));
    let a_id = a_dao
        .create_paste_data(
            &PasteData {
                app_instance_id: a.id().into(),
                paste_state: crosspaste_core::paste::paste_state::LOADED,
                ..a_text.clone()
            },
            None,
        )
        .unwrap();
    let b_id = b_dao
        .create_paste_data(
            &PasteData {
                app_instance_id: b.id().into(),
                paste_state: crosspaste_core::paste::paste_state::LOADED,
                ..b_text.clone()
            },
            None,
        )
        .unwrap();
    let (outbound, inbound) = timeout(Duration::from_secs(10), async {
        tokio::join!(
            a_service.send_local(a_id, b.id()),
            b_service.send_local(b_id, a.id())
        )
    })
    .await
    .unwrap();
    outbound.unwrap();
    inbound.unwrap();
    for (dao, peer, expected, receipt) in [
        (&a_dao, b.id(), b_text, b_id),
        (&b_dao, a.id(), a_text, a_id),
    ] {
        let stored = dao
            .get_paste_data_list(10)
            .unwrap()
            .into_iter()
            .find(|p| p.remote)
            .unwrap();
        assert_eq!(stored.hash, expected.hash);
        assert_eq!(stored.app_instance_id, peer);
        assert_eq!(dao.pull_after_id(peer).unwrap(), Some(receipt));
    }
    assert!(matches!(
        a_relay.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    assert!(matches!(
        b_relay.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    a_ws.sessions.stop().await;
    b_ws.sessions.stop().await;
}

#[tokio::test]
async fn discovery_session_can_exchange_pastes_and_keeps_its_endpoint() {
    use crate::sync::sync_event::DiscoveryHint;
    use crate::sync::sync_resolver::test_support::sync_resolver_with_websocket;

    let a = Device::new("a");
    let b = Device::new("b");
    a.pair(&b);
    a.know(&b, 0, Vec::new(), sync_state::DISCONNECTED, None);
    b.know(&a, 0, Vec::new(), sync_state::CONNECTED, None);
    let a_ws = connector(&a);
    let b_ws = connector(&b);
    let (a_service, a_dao, _) = paste_service(&a, &a_ws, false);
    let (b_service, b_dao, _) = paste_service(&b, &b_ws, false);
    let a_ws = a_ws.with_paste_sync(a_service);
    let b_ws = b_ws.with_paste_sync(b_service);
    let server = b
        .serve_routes(b.sync_manager(), ws_routing(b_ws.clone()))
        .await;
    let alternate = b
        .serve_routes(b.sync_manager(), ws_routing(b_ws.clone()))
        .await;
    let resolver = sync_resolver_with_websocket(
        a.id(),
        a.dao.clone(),
        a.secure_store.clone(),
        a.network_interface_service.clone(),
        a.sync_info_factory.clone(),
        a_ws.clone(),
    );
    let hint = |port| DiscoveryHint {
        peer: b.id().into(),
        port,
        addresses: vec![LOOPBACK.parse().unwrap()],
    };
    resolver.refresh_discovered_peer(hint(server.port)).await;
    wait_until(|| a_ws.sessions.is_connected(b.id())).await;
    let first_session = a_ws.sessions.session(b.id()).unwrap();
    resolver.refresh_discovered_peer(hint(alternate.port)).await;
    assert_eq!(a.stored(b.id()).port, i32::from(server.port));
    assert!(
        a_ws.sessions
            .session(b.id())
            .unwrap()
            .outgoing
            .same_channel(&first_session.outgoing)
    );

    for (sessions, from, to, dao) in [
        (&a_ws.sessions, a.id(), b.id(), b_dao),
        (&b_ws.sessions, b.id(), a.id(), a_dao),
    ] {
        let mut paste = text_paste(17, from);
        paste.app_instance_id = from.into();
        sessions
            .send_paste_with_timeout(to, &paste, Vec::new(), true, false, Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(dao.pull_after_id(from).unwrap(), Some(17));
    }
    a_ws.sessions.stop().await;
    b_ws.sessions.stop().await;
}

#[tokio::test]
async fn discovery_refreshes_stale_http_while_preserving_the_inbound_session() {
    use crate::sync::sync_event::DiscoveryHint;
    use crate::sync::sync_resolver::test_support::sync_resolver_with_websocket;
    use crate::sync::test_support::closed_port;

    let local = Device::new("local");
    let peer = Device::new("peer");
    local.pair(&peer);
    let local_ws = connector(&local);
    let peer_ws = connector(&peer);
    let candidate = peer
        .serve_routes(peer.sync_manager(), ws_routing(peer_ws.clone()))
        .await;
    let stale_port = closed_port().await;
    local.know(
        &peer,
        stale_port,
        vec![host(LOOPBACK, 0)],
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    let local_server = serve(ws_routing(local_ws.clone())).await;
    let mut socket = dial(
        local_server.port,
        "appInstanceId=peer&targetAppInstanceId=local&authVersion=1",
    )
    .await;
    let mut auth = authenticate(&mut socket, &peer_ws, local.id()).await;
    heartbeat_round_trip(&mut socket, &mut auth).await;
    let inbound = local_ws.sessions.session(peer.id()).unwrap();

    let resolver = sync_resolver_with_websocket(
        local.id(),
        local.dao.clone(),
        local.secure_store.clone(),
        local.network_interface_service.clone(),
        local.sync_info_factory.clone(),
        local_ws.clone(),
    );
    resolver
        .refresh_discovered_peer(DiscoveryHint {
            peer: peer.id().into(),
            port: candidate.port,
            addresses: vec![LOOPBACK.parse().unwrap()],
        })
        .await;

    let refreshed = local.stored(peer.id());
    assert_eq!(refreshed.port, i32::from(candidate.port));
    assert_eq!(refreshed.connect_state, sync_state::CONNECTED);
    assert!(
        local_ws
            .sessions
            .session(peer.id())
            .unwrap()
            .outgoing
            .same_channel(&inbound.outgoing)
    );
    heartbeat_round_trip(&mut socket, &mut auth).await;
    local_ws.sessions.stop().await;
    peer_ws.sessions.stop().await;
}

#[tokio::test]
async fn extension_receives_a_large_paste_as_one_encrypted_frame() {
    let mut extension = Device::new("extension");
    extension.app_info.pairing_version = Some(2);
    let server = Device::new("server");
    extension.pair(&server);
    server.know(&extension, 0, Vec::new(), sync_state::CONNECTED, None);
    server.database.connection().execute(
        "UPDATE SyncRuntimeInfoEntity SET platformName = 'ChromeExtension' WHERE appInstanceId = ?",
        [extension.id()],
    ).unwrap();
    let server_ws = connector(&server);
    let (service, dao, _) = paste_service(&server, &server_ws, false);
    let listening = serve(ws_routing(
        server_ws.clone().with_paste_sync(service.clone()),
    ))
    .await;
    let mut socket = dial(
        listening.port,
        "appInstanceId=extension&targetAppInstanceId=server&authVersion=1",
    )
    .await;
    let mut auth = authenticate(&mut socket, &connector(&extension), server.id()).await;
    heartbeat_round_trip(&mut socket, &mut auth).await;

    let paste = PasteData {
        app_instance_id: server.id().into(),
        paste_state: crosspaste_core::paste::paste_state::LOADED,
        ..text_paste(0, &"a".repeat(FRAME_LIMIT + 64))
    };
    let id = dao.create_paste_data(&paste, None).unwrap();
    let error = server_ws
        .sessions
        .send_paste(extension.id(), &paste, Vec::new(), true, false)
        .await
        .unwrap_err();
    assert!(
        matches!(error, crate::net::client_api::ClientApiError::Failure(fail) if fail.error_code == Code::SYNC_PASTE_ERROR.code())
    );

    let read = async {
        let Some(Message::Text(header)) = socket.receive().await.unwrap() else {
            panic!("expected paste envelope header");
        };
        let header: WsEnvelopeHeader = serde_json::from_str(&header).unwrap();
        assert_eq!(header.kind, message_type::PASTE_PUSH);
        assert_eq!(header.payload_chunk_count, 1);
        assert!(header.encrypted);
        assert!(header.request_id.is_none());
        let Some(Message::Binary(payload)) = socket.receive().await.unwrap() else {
            panic!("expected a single paste payload frame");
        };
        assert!(payload.len() > FRAME_LIMIT);
        assert!(auth.verify(&header, &payload));
        let body = auth.shared_processor().decrypt(&payload).unwrap();
        let delivered: PasteData = serde_json::from_slice(&body).unwrap();
        assert_eq!(delivered.id, id);
        assert_eq!(delivered.hash, paste.hash);
    };
    let (sent, ()) = timeout(Duration::from_secs(5), async {
        tokio::join!(service.send_local(id, extension.id()), read)
    })
    .await
    .unwrap();
    sent.unwrap();
    heartbeat_round_trip(&mut socket, &mut auth).await;
    server_ws.sessions.stop().await;
}

#[tokio::test]
async fn ack_tracks_commits_permissions_legacy_delivery_and_retries() {
    let client = Device::new("client");
    let server = Device::new("server");
    client.pair(&server);
    server.know(&client, 0, Vec::new(), sync_state::CONNECTED, None);
    let server_ws = connector(&server);
    let (service, dao, mut relays) = paste_service(&server, &server_ws, true);
    let listening = serve(ws_routing(server_ws.clone().with_paste_sync(service))).await;
    let mut socket = dial(
        listening.port,
        "appInstanceId=client&targetAppInstanceId=server&authVersion=1",
    )
    .await;
    let mut auth = authenticate(&mut socket, &connector(&client), "server").await;

    server.database.connection().execute_batch(
        "CREATE TRIGGER fail_live BEFORE INSERT ON PasteDataEntity BEGIN SELECT RAISE(ABORT, 'write failed'); END;"
    ).unwrap();
    let first = text_paste(11, "first");
    raw_paste(&mut socket, &mut auth, &first, Some("write-failed")).await;
    assert_eq!(
        verified_reply(&mut socket, &mut auth, message_type::ERROR, "write-failed").await,
        b"SYNC_PASTE_ERROR"
    );
    assert!(dao.get_paste_data_list(10).unwrap().is_empty());
    assert_eq!(dao.pull_after_id(client.id()).unwrap(), Some(0));
    server
        .database
        .connection()
        .execute_batch("DROP TRIGGER fail_live")
        .unwrap();

    let mut peer = server.stored(client.id());
    peer.allow_receive = false;
    server.dao.update_allow_receive(&peer).unwrap();
    raw_paste(&mut socket, &mut auth, &first, Some("disabled")).await;
    assert_eq!(
        verified_reply(&mut socket, &mut auth, message_type::ERROR, "disabled").await,
        b"SYNC_NOT_ALLOW_RECEIVE_BY_USER"
    );
    peer.allow_receive = true;
    server.dao.update_allow_receive(&peer).unwrap();

    raw_paste(&mut socket, &mut auth, &first, Some("retry")).await;
    verified_reply(
        &mut socket,
        &mut auth,
        message_type::PASTE_PUSH_ACK,
        "retry",
    )
    .await;
    assert_eq!(dao.pull_after_id(client.id()).unwrap(), Some(11));
    assert_eq!(dao.get_paste_data_list(10).unwrap().len(), 1);
    assert!(relays.try_recv().is_ok());

    raw_paste(
        &mut socket,
        &mut auth,
        &text_paste(12, "extension without request ID"),
        None,
    )
    .await;
    // Control frames (HEARTBEAT) are decoupled from business paste ingestion, and relay
    // enqueueing runs after the blocking SQLite commit returns, so await both the watermark
    // update and the relay job.
    heartbeat_round_trip(&mut socket, &mut auth).await;
    wait_until(|| dao.pull_after_id(client.id()).unwrap() == Some(12)).await;
    timeout(Duration::from_secs(5), relays.recv())
        .await
        .expect("timed out waiting for paste 12 relay job")
        .expect("relay queue closed unexpectedly");

    // Retry an ID below the high-water mark after a newer live paste landed.
    raw_paste(&mut socket, &mut auth, &first, Some("older-retry")).await;
    verified_reply(
        &mut socket,
        &mut auth,
        message_type::PASTE_PUSH_ACK,
        "older-retry",
    )
    .await;
    assert!(relays.try_recv().is_err());
    assert_eq!(dao.get_paste_data_list(10).unwrap().len(), 2);
    server_ws.sessions.stop().await;
}

#[tokio::test]
async fn acknowledgements_cannot_cross_sessions_and_expire_without_a_reply() {
    let server = Device::new("server");
    let a = Device::new("a");
    let b = Device::new("b");
    server.pair(&a);
    server.pair(&b);
    let server_ws = connector(&server);
    let listening = serve(ws_routing(server_ws.clone())).await;
    let mut a_socket = dial(
        listening.port,
        "appInstanceId=a&targetAppInstanceId=server&authVersion=1",
    )
    .await;
    let mut b_socket = dial(
        listening.port,
        "appInstanceId=b&targetAppInstanceId=server&authVersion=1",
    )
    .await;
    let (mut a_auth, mut b_auth) = (
        authenticate(&mut a_socket, &connector(&a), "server").await,
        authenticate(&mut b_socket, &connector(&b), "server").await,
    );
    heartbeat_round_trip(&mut a_socket, &mut a_auth).await;
    heartbeat_round_trip(&mut b_socket, &mut b_auth).await;

    // Explicitly advertise ACK support from the fixture, as Kotlin does.
    let processor = a.secure_store.get_message_processor("server").unwrap();
    let mut a_socket = dial(
        listening.port,
        "appInstanceId=a&targetAppInstanceId=server&authVersion=1",
    )
    .await;
    let challenge: WsAuthChallenge = read_auth(&mut a_socket, message_type::AUTH_CHALLENGE)
        .await
        .unwrap();
    write_auth(
        &mut a_socket,
        message_type::AUTH_PROOF,
        &WsAuthProof {
            authentication_code: processor
                .authentication_code(&handshake_payload(CLIENT_PROOF, "a", "server", &challenge))
                .to_vec(),
            pairing_version: Some(3),
            capabilities: vec![capability::PASTE_PUSH_ACK.into()],
        },
    )
    .await
    .unwrap();
    let _: WsAuthProof = read_auth(&mut a_socket, message_type::AUTH_ACK)
        .await
        .unwrap();
    let mut a_auth =
        WsAuthenticationContext::new(challenge.session_id, "a".into(), "server".into(), processor);
    heartbeat_round_trip(&mut a_socket, &mut a_auth).await;

    let paste = text_paste(17, "wait for ack");
    let sent = server_ws.sessions.send_paste_with_timeout(
        "a",
        &paste,
        Vec::new(),
        false,
        false,
        Duration::from_millis(250),
    );
    let spoof = async {
        let (header, payload) = read_envelope(&mut a_socket, 1).await.unwrap().unwrap();
        assert!(a_auth.verify(&header, &payload));
        let mut ack = WsEnvelopeHeader::new(message_type::PASTE_PUSH_ACK);
        ack.request_id = header.request_id;
        assert!(ack.request_id.is_some());
        send_envelope(&mut b_socket, &mut b_auth, ack, Vec::new(), false)
            .await
            .unwrap();
        heartbeat_round_trip(&mut b_socket, &mut b_auth).await;
    };
    let (result, ()) = tokio::join!(sent, spoof);
    assert_eq!(
        result,
        Err(crate::net::client_api::ClientApiError::RequestTimeout)
    );
    server_ws.sessions.stop().await;
}

#[tokio::test]
async fn relays_only_new_live_pastes_to_unseen_compatible_peers() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::net::sync_api::{VERSION, VersionRelation};
    use crate::routing::paste::{PasteRouting, paste_routing};
    use crate::sync::push_session_manager::PushSessionManager;
    use crosspaste_storage::path::UserDataPathProvider;

    let a = Device::new("extension");
    let b = Device::new("relay");
    let c = Device::new("receiver");
    a.pair(&b);
    b.pair(&c);
    b.know(&a, 0, Vec::new(), sync_state::CONNECTED, None);
    b.database.connection().execute(
        "UPDATE SyncRuntimeInfoEntity SET platformName = 'ChromeExtension' WHERE appInstanceId = ?",
        [a.id()],
    ).unwrap();
    c.know(&b, 0, Vec::new(), sync_state::DISCONNECTED, None);

    let c_ws = connector(&c);
    let (c_service, c_dao, mut c_relays) = paste_service(&c, &c_ws, true);
    let manager = c.sync_manager();
    manager.start();
    wait_until(|| manager.get_sync_handler(b.id()).is_some()).await;
    let paths = Arc::new(UserDataPathProvider::new("unused".into()));
    let push = Arc::new(PushSessionManager::new(
        c_dao.clone(),
        paths,
        c.secure_store.secure_key_pair().clone(),
        &crate::config::AppConfig::default(),
    ));
    let c_routes = paste_routing(Arc::new(
        PasteRouting::new(c.id().into(), manager.clone(), c_dao.clone(), 8, push)
            .with_paste_sync(c_service),
    ));
    let c_server = c.serve_routes(manager.clone(), c_routes).await;
    b.know(
        &c,
        c_server.port,
        vec![host(LOOPBACK, 0)],
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    let incompatible = Device::new("incompatible");
    let incompatible_attempts = Arc::new(AtomicUsize::new(0));
    let wrong_version = || async { (VERSION + 1).to_string() };
    let incompatible_server = serve(
        Router::new()
            .route("/sync/heartbeat", get(wrong_version))
            .route(
                "/sync/heartbeat/syncInfo",
                axum::routing::post(wrong_version),
            )
            .route(
                "/sync/paste",
                axum::routing::post({
                    let attempts = incompatible_attempts.clone();
                    move || async move {
                        attempts.fetch_add(1, Ordering::SeqCst);
                        StatusCode::OK
                    }
                }),
            ),
    )
    .await;
    b.pair(&incompatible);
    b.know(
        &incompatible,
        incompatible_server.port,
        vec![host(LOOPBACK, 0)],
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    // Keep the persisted state connected to isolate the handler's version check.
    b.database.connection().execute_batch(
        "CREATE TRIGGER keep_test_peer_connected BEFORE UPDATE OF connectState ON SyncRuntimeInfoEntity
         WHEN OLD.appInstanceId = 'incompatible' BEGIN SELECT RAISE(IGNORE); END;"
    ).unwrap();

    let b_ws = connector(&b);
    let relay_manager = b.sync_manager();
    let (service, b_dao, relays) = {
        let dao = Arc::new(crosspaste_storage::paste::SqlPasteDao::new(
            b.app_info.clone(),
            b.database.clone(),
            Arc::new(crosspaste_storage::path::UserDataPathProvider::new(
                "unused".into(),
            )),
        ));
        let (service, queue) = PasteSyncService::new(
            b.id().into(),
            dao.clone(),
            b.dao.clone(),
            Arc::new(crate::net::paste_client::PasteClient::new(
                b.id().into(),
                b.secure_store.clone(),
            )),
            b_ws.sessions.clone(),
            &{
                let mut cfg = crate::config::AppConfig::default();
                cfg.sync.enable_encrypt_sync = true;
                cfg.sync.enable_clipboard_relay = true;
                cfg
            },
        );
        (
            Arc::new(service.with_sync_manager(relay_manager.clone())),
            dao,
            queue,
        )
    };
    relay_manager.start();
    wait_until(|| {
        relay_manager.get_sync_handler(c.id()).is_some()
            && relay_manager
                .get_sync_handler(incompatible.id())
                .is_some_and(|handler| {
                    handler.current_version_relation() == VersionRelation::LowerThan
                })
    })
    .await;
    assert_eq!(b.state_of(incompatible.id()), sync_state::CONNECTED);
    let relaying = tokio::spawn({
        let service = service.clone();
        async move { service.run_sync_jobs(relays).await }
    });
    let b_server = serve(ws_routing(b_ws.clone().with_paste_sync(service))).await;
    let mut socket = dial(
        b_server.port,
        "appInstanceId=extension&targetAppInstanceId=relay&authVersion=1",
    )
    .await;
    let mut auth = authenticate(&mut socket, &connector(&a), b.id()).await;
    let mut already_seen = WsEnvelopeHeader::new(message_type::PASTE_PUSH);
    already_seen.relay_seen = Some(vec![c.id().into()]);
    send_envelope(
        &mut socket,
        &mut auth,
        already_seen,
        serde_json::to_vec(&text_paste(1, "seen")).unwrap(),
        false,
    )
    .await
    .unwrap();
    let fresh = text_paste(2, "relay this");
    raw_paste(&mut socket, &mut auth, &fresh, Some("relay")).await;
    verified_reply(
        &mut socket,
        &mut auth,
        message_type::PASTE_PUSH_ACK,
        "relay",
    )
    .await;
    let _ = timeout(Duration::from_secs(5), c_relays.recv())
        .await
        .unwrap()
        .unwrap();

    let mut history = text_paste(3, "history only");
    bind_peer(&mut history, a.id());
    assert_eq!(
        b_dao.reserve_pull_receipts(a.id(), &[history.id]).unwrap(),
        [history.id]
    );
    b_dao.complete_pull_receipt(&history, true).unwrap();
    raw_paste(&mut socket, &mut auth, &fresh, Some("repeat")).await;
    verified_reply(
        &mut socket,
        &mut auth,
        message_type::PASTE_PUSH_ACK,
        "repeat",
    )
    .await;

    assert!(
        timeout(Duration::from_millis(200), c_relays.recv())
            .await
            .is_err()
    );
    assert!(
        timeout(Duration::from_millis(50), read_envelope(&mut socket, 1))
            .await
            .is_err()
    );
    let rows = c_dao.get_paste_data_list(10).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].hash, fresh.hash);
    assert_eq!(rows[0].app_instance_id, b.id());
    assert_eq!(incompatible_attempts.load(Ordering::SeqCst), 0);
    assert_eq!(b_dao.get_paste_data_list(10).unwrap().len(), 3);
    relaying.abort();
    b_ws.sessions.stop().await;
    relay_manager.stop();
    manager.stop();
}

#[tokio::test]
async fn http_liveness_resumes_after_the_websocket_closes() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::net::response::success_json;
    use crate::net::sync_api::VERSION;
    use crate::sync::sync_manager::SyncManager;

    let local = Device::new("z-local");
    let peer = Device::new("a-peer");
    local.pair(&peer);
    let local_ws = connector(&local);
    let local_server = serve(ws_routing(local_ws.clone())).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let peer_server = serve(Router::new().route(
        "/sync/heartbeat",
        get({
            let calls = calls.clone();
            move || {
                let calls = calls.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    success_json(VERSION)
                }
            }
        }),
    ))
    .await;
    local.know(
        &peer,
        peer_server.port,
        vec![host(LOOPBACK, 0)],
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    let mut socket = dial(
        local_server.port,
        "appInstanceId=a-peer&targetAppInstanceId=z-local&authVersion=1",
    )
    .await;
    let mut auth = authenticate(&mut socket, &connector(&peer), local.id()).await;
    heartbeat_round_trip(&mut socket, &mut auth).await;

    let manager = Arc::new(SyncManager::new(
        Arc::new(
            crate::sync::sync_resolver::test_support::sync_resolver_with_websocket(
                local.id(),
                local.dao.clone(),
                local.secure_store.clone(),
                local.network_interface_service.clone(),
                local.sync_info_factory.clone(),
                local_ws.clone(),
            ),
        ),
        local.dao.clone(),
    ));
    manager.start();
    wait_until(|| manager.get_sync_handler(peer.id()).is_some()).await;
    assert_eq!(local.state_of(peer.id()), sync_state::CONNECTED);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    local.interfaces.lock().unwrap().clear(); // Only the plain heartbeat is needed.
    socket.send(Message::Close(None)).await.unwrap();
    wait_until(|| calls.load(Ordering::SeqCst) > 0).await;
    assert_eq!(local.state_of(peer.id()), sync_state::CONNECTED);
    manager.stop();
    local_ws.sessions.stop().await;
}

#[tokio::test]
async fn lifecycle_notices_reach_the_peer_over_its_session() {
    let client = Device::new("client");
    let server = Device::new("server");
    client.pair(&server);
    let server = connector(&server);
    let client = connector(&client);
    let mut notices = server.sessions.take_notices().unwrap();
    assert!(server.sessions.take_notices().is_none());
    let server_listening = serve(ws_routing(server.clone())).await;

    // No session yet: the caller falls back to HTTP.
    assert!(
        !client
            .sessions
            .send_control("server", message_type::NOTIFY_EXIT, Duration::from_secs(1))
            .await
    );
    client.connect_after_heartbeat(
        "server",
        crate::platform_utils::platform(),
        HostAndPort::new(LOOPBACK, server_listening.port),
    );
    wait_until(|| client.sessions.is_connected("server") && server.sessions.is_connected("client"))
        .await;

    let server_session_id = server.sessions.current_session_id("client").unwrap();
    for (kind, expected) in [
        (
            message_type::NOTIFY_EXIT,
            PeerNotice::Exit {
                peer: "client".into(),
                session_id: server_session_id,
            },
        ),
        (
            message_type::NOTIFY_REMOVE,
            PeerNotice::Remove("client".into()),
        ),
    ] {
        assert!(
            client
                .sessions
                .send_control("server", kind, Duration::from_secs(5))
                .await
        );
        let notice = timeout(Duration::from_secs(5), notices.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(notice, expected);
    }
    // The session survives a notice; the receiver decides what to do with the peer.
    assert!(server.sessions.is_connected("client"));
    client.sessions.stop().await;
    server.sessions.stop().await;
}

#[tokio::test]
async fn lifecycle_notices_beyond_the_queue_bound_are_dropped() {
    let sessions = WsSessionManager::default();
    let mut notices = sessions.take_notices().unwrap();
    for i in 0..65 {
        sessions.notice(PeerNotice::Exit {
            peer: format!("peer-{i}"),
            session_id: i as u64,
        });
    }
    let mut received = Vec::new();
    while let Ok(notice) = notices.try_recv() {
        received.push(notice);
    }
    assert_eq!(received.len(), 64);
    assert_eq!(
        received[63],
        PeerNotice::Exit {
            peer: "peer-63".into(),
            session_id: 63,
        }
    );
    // Draining makes room again.
    sessions.notice(PeerNotice::Remove("peer".into()));
    assert_eq!(notices.try_recv(), Ok(PeerNotice::Remove("peer".into())));
}

mod extension_file_pull {
    use std::fs;

    use crosspaste_core::dto::pull::WsPullFileRequest;
    use crosspaste_core::paste::paste_state;
    use crosspaste_storage::paste::SqlPasteDao;
    use crosspaste_storage::paste::files::get_file_paths;
    use crosspaste_storage::path::UserDataPathProvider;

    use super::*;
    use crate::net::client_api::pull::PullClientApi;
    use crate::net::paste_client::PasteClient;
    use crate::net::ws::test_support::{ExtensionSession, extension_file_paste, know_extension};
    use crate::sync::sync_manager::SyncManager;

    struct Desktop {
        extension: ExtensionSession,
        dao: Arc<SqlPasteDao>,
        database: Arc<crosspaste_storage::Database>,
        manager: Arc<SyncManager>,
        ws: WsClientConnector,
        _pull: Arc<PastePullService>,
        _storage: tempfile::TempDir,
    }

    /// A desktop that pulls files, and an authenticated extension session to it.
    async fn connect() -> Desktop {
        let extension = Device::new("extension");
        let desktop = Device::new("desktop");
        extension.pair(&desktop);
        know_extension(&desktop, &extension);
        let storage = tempfile::tempdir().unwrap();
        let dao = Arc::new(SqlPasteDao::new(
            desktop.app_info.clone(),
            desktop.database.clone(),
            Arc::new(UserDataPathProvider::new(storage.path().into())),
        ));
        let (manager, ws) = desktop.sync_manager_with_websocket();
        let pull = Arc::new(
            PastePullService::new(
                dao.clone(),
                PullClientApi::new(
                    Arc::new(PasteClient::new(
                        desktop.id().into(),
                        desktop.secure_store.clone(),
                    )),
                    false,
                ),
                manager.clone(),
                &crate::config::AppConfig::default(),
            )
            .with_ws_sessions(ws.sessions.clone()),
        );
        let listening = serve(ws_routing(ws.clone().with_file_pull(pull.clone()))).await;
        manager.start();
        wait_until(|| manager.get_sync_handler(extension.id()).is_some()).await;
        let session = ExtensionSession::connect(listening.port, &extension, desktop.id()).await;
        wait_until(|| ws.sessions.is_connected(extension.id())).await;
        Desktop {
            extension: session,
            dao,
            database: desktop.database.clone(),
            manager,
            ws,
            _pull: pull,
            _storage: storage,
        }
    }

    impl Desktop {
        fn rows(&self) -> i64 {
            self.database
                .connection()
                .query_row("SELECT COUNT(*) FROM PasteDataEntity", [], |row| row.get(0))
                .unwrap()
        }

        async fn stop(self) {
            self.manager.stop();
            self.ws.sessions.stop().await;
        }
    }

    #[tokio::test]
    async fn files_from_an_extension_are_pulled_whole_over_its_session() {
        let mut desktop = connect().await;
        // Two files past the first chunk together, so the second lands across its boundary,
        // around an empty one.
        let first: Vec<u8> = (0..600 * 1024).map(|i| (i % 251) as u8).collect();
        let second: Vec<u8> = (0..600 * 1024).map(|i| (i % 241) as u8 ^ 0x5a).collect();
        let files: [(&str, &[u8]); 3] = [
            ("first.bin", &first),
            ("empty.txt", b""),
            ("second.bin", &second),
        ];
        let paste = extension_file_paste("extension", &files);
        let item_hash = paste.paste_appear_item.as_ref().unwrap().hash().to_owned();
        desktop.extension.push(&paste).await;

        for (name, content) in files {
            let request = desktop
                .extension
                .answer(|_| (message_type::FILE_PULL_RESPONSE, content.to_vec()))
                .await;
            // Kotlin `pullFilesViaWs`: by the item's hash and the file's name only.
            assert_eq!(
                request,
                WsPullFileRequest::Whole {
                    id: 0,
                    hash: item_hash.clone(),
                    file_name: name.into(),
                    relative_path: None,
                }
            );
        }

        wait_until(|| {
            desktop
                .dao
                .get_paste_data_list(10)
                .unwrap()
                .first()
                .is_some_and(|row| row.paste_state == paste_state::LOADED)
        })
        .await;
        let row = desktop.dao.get_paste_data_list(10).unwrap().remove(0);
        let paths = get_file_paths(
            row.paste_appear_item.as_ref().unwrap(),
            desktop.dao.user_data_path_provider(),
        );
        let landed: Vec<_> = paths.iter().map(|path| fs::read(path).unwrap()).collect();
        assert!(landed == [first.clone(), Vec::new(), second.clone()]);
        assert_eq!(
            desktop.dao.pull_after_id("extension").unwrap(),
            Some(paste.id)
        );
        desktop.stop().await;
    }

    #[tokio::test]
    async fn a_mismatched_or_refused_file_discards_the_receive() {
        let mut desktop = connect().await;
        let paste = extension_file_paste("extension", &[("notes.txt", b"hello")]);

        desktop.extension.push(&paste).await;
        desktop
            .extension
            .answer(|_| (message_type::FILE_PULL_RESPONSE, b"HELLO".to_vec()))
            .await;
        wait_until(|| desktop.rows() == 0).await;

        // Released for a retry of the same notice, which the extension refuses this time.
        desktop.extension.push(&paste).await;
        desktop
            .extension
            .answer(|_| (message_type::ERROR, b"Blob not found".to_vec()))
            .await;
        wait_until(|| desktop.rows() == 0).await;
        desktop.extension.heartbeat().await;
        desktop.stop().await;
    }

    /// Only a `file_pull_response` completes the request, whatever another reply carries.
    #[tokio::test]
    async fn an_error_reply_fails_the_pull_even_with_the_right_bytes() {
        let mut desktop = connect().await;
        let paste = extension_file_paste("extension", &[("notes.txt", b"hello")]);
        desktop.extension.push(&paste).await;
        desktop
            .extension
            .answer(|_| (message_type::ERROR, b"hello".to_vec()))
            .await;
        wait_until(|| desktop.rows() == 0).await;
        desktop.extension.heartbeat().await;
        assert!(desktop.dao.get_paste_data_list(10).unwrap().is_empty());
        desktop.stop().await;
    }

    #[tokio::test]
    async fn a_file_too_large_for_one_frame_is_not_requested() {
        let mut desktop = connect().await;
        let large = vec![0; FRAME_LIMIT + 1];
        let paste = extension_file_paste("extension", &[("large.bin", &large)]);
        desktop.extension.push(&paste).await;
        // The next message is the heartbeat's answer, not a file request.
        desktop.extension.heartbeat().await;
        assert_eq!(desktop.rows(), 0);
        desktop.stop().await;
    }

    #[tokio::test]
    async fn file_requests_to_the_desktop_are_answered_with_an_error() {
        let mut desktop = connect().await;
        let mut header = WsEnvelopeHeader::new(message_type::FILE_PULL_REQUEST);
        header.request_id = Some("pull".into());
        let request = WsPullFileRequest::Whole {
            id: 1,
            hash: String::new(),
            file_name: "notes.txt".into(),
            relative_path: None,
        };
        desktop
            .extension
            .send(header, serde_json::to_vec(&request).unwrap())
            .await;
        let (reply, _) = desktop.extension.next().await;
        assert_eq!(reply.kind, message_type::ERROR);
        assert_eq!(reply.request_id.as_deref(), Some("pull"));
        desktop.stop().await;
    }
}

#[tokio::test]
async fn pause_rejects_new_handshakes_cancels_inflight_and_resume_restores() {
    let client = Device::new("client");
    let server = Device::new("server");
    client.pair(&server);
    let server = connector(&server);
    let client = connector(&client);
    let listening = serve(ws_routing(server.clone())).await;
    let query = "appInstanceId=client&targetAppInstanceId=server&authVersion=1";

    let mut active = dial(listening.port, query).await;
    let mut auth = authenticate(&mut active, &client, "server").await;
    // Also verify HEARTBEAT_ACK echoes request_id (#5345/#5346).
    let mut hb = WsEnvelopeHeader::new(message_type::HEARTBEAT);
    hb.request_id = Some("hb-req-1".into());
    send_envelope(&mut active, &mut auth, hb, Vec::new(), false)
        .await
        .unwrap();
    let (ack, _) = read_envelope(&mut active, 1).await.unwrap().unwrap();
    assert_eq!(ack.kind, message_type::HEARTBEAT_ACK);
    assert_eq!(ack.request_id.as_deref(), Some("hb-req-1"));

    // Start an in-flight handshake that hasn't answered AUTH_CHALLENGE yet.
    let mut inflight = dial(listening.port, query).await;
    let _: WsAuthChallenge = read_auth(&mut inflight, message_type::AUTH_CHALLENGE)
        .await
        .unwrap();

    // Pause closes active + cancels in-flight and rejects new upgrades with 1001 (AWAY).
    timeout(Duration::from_secs(2), server.sessions.pause())
        .await
        .unwrap();
    expect_close(&mut active, close_code::NORMAL).await;
    expect_close(&mut inflight, close_code::NORMAL).await;
    assert!(!server.sessions.is_accepting_sessions());
    assert!(server.sessions.is_paused());

    let mut rejected = dial(listening.port, query).await;
    expect_close(&mut rejected, close_code::AWAY).await;

    // Resume restores normal session acceptance.
    server.sessions.resume();
    assert!(server.sessions.is_accepting_sessions());
    let mut resumed = dial(listening.port, query).await;
    let mut resumed_auth = authenticate(&mut resumed, &client, "server").await;
    heartbeat_round_trip(&mut resumed, &mut resumed_auth).await;
    assert!(server.sessions.is_connected("client"));
    server.sessions.stop().await;
}

#[tokio::test]
async fn inbound_business_queue_overflow_closes_session_with_try_again_later() {
    let client = Device::new("client");
    let server = Device::new("server");
    client.pair(&server);
    // Tiny payload budget (64 bytes) so a single PASTE_PUSH > 64 bytes overflows immediately
    // and closes the session with RFC 6455 1013 (TRY_AGAIN_LATER).
    let server = connector(&server).with_inbound_queue_limits(64, 256);
    let client = connector(&client);
    let listening = serve(ws_routing(server.clone())).await;
    let query = "appInstanceId=client&targetAppInstanceId=server&authVersion=1";

    let mut socket = dial(listening.port, query).await;
    let mut auth = authenticate(&mut socket, &client, "server").await;
    heartbeat_round_trip(&mut socket, &mut auth).await;

    let mut push = WsEnvelopeHeader::new(message_type::PASTE_PUSH);
    push.request_id = Some("too-large-for-budget".into());
    send_envelope(&mut socket, &mut auth, push, vec![b'x'; 128], false)
        .await
        .unwrap();

    expect_close(&mut socket, CLOSE_CODE_TRY_AGAIN_LATER).await;
    wait_until(|| !server.sessions.is_connected("client")).await;
    server.sessions.stop().await;
}

#[tokio::test(start_paused = true)]
async fn simultaneous_opposite_direction_collision_tie_breaks_deterministically() {
    use super::session_manager::SIMULTANEOUS_HANDSHAKE_WINDOW;

    // 1. Existing Inbound ("session-zzz") vs incoming Outbound ("session-aaa") within window:
    //    existing has the lexicographically larger session_id, so incoming is rejected.
    let sessions = Arc::new(WsSessionManager::default());
    let (inbound, mut inbound_stopped) = sessions.reserve("peer".into(), false).unwrap();
    let (inbound_tx, _inbound_rx) = mpsc::channel(OUTGOING_CAPACITY);
    assert!(inbound.register(
        SessionCapabilities::default(),
        inbound_tx,
        Arc::new(SessionActivity::default()),
        false,
        SessionDirection::Inbound,
        "session-zzz".into(),
        true,
    ));

    let (outbound, _outbound_stopped) = sessions.reserve("peer".into(), false).unwrap();
    let (outbound_tx, _outbound_rx) = mpsc::channel(OUTGOING_CAPACITY);
    assert!(!outbound.register(
        SessionCapabilities::default(),
        outbound_tx,
        Arc::new(SessionActivity::default()),
        false,
        SessionDirection::Outbound,
        "session-aaa".into(),
        true,
    ));
    drop(outbound);
    assert_eq!(
        sessions.current_handshake_session_id("peer").as_deref(),
        Some("session-zzz")
    );
    assert!(inbound_stopped.try_recv().is_err());

    // 2. Opposite registration order: existing Outbound ("session-aaa") vs incoming Inbound
    //    ("session-zzz") within window: incoming wins and closes the older session.
    let sessions_rev = Arc::new(WsSessionManager::default());
    let (outbound_first, mut outbound_first_stopped) =
        sessions_rev.reserve("peer".into(), true).unwrap();
    let (tx1, _rx1) = mpsc::channel(OUTGOING_CAPACITY);
    assert!(outbound_first.register(
        SessionCapabilities::default(),
        tx1,
        Arc::new(SessionActivity::default()),
        false,
        SessionDirection::Outbound,
        "session-aaa".into(),
        true,
    ));

    let (inbound_second, mut inbound_second_stopped) =
        sessions_rev.reserve("peer".into(), false).unwrap();
    let (tx2, _rx2) = mpsc::channel(OUTGOING_CAPACITY);
    assert!(inbound_second.register(
        SessionCapabilities::default(),
        tx2,
        Arc::new(SessionActivity::default()),
        false,
        SessionDirection::Inbound,
        "session-zzz".into(),
        true,
    ));
    assert!(outbound_first_stopped.try_recv().is_ok());
    drop(outbound_first);
    assert_eq!(
        sessions_rev.current_handshake_session_id("peer").as_deref(),
        Some("session-zzz")
    );
    assert!(inbound_second_stopped.try_recv().is_err());

    // 3. Same-direction reconnect always replaces unconditionally even with a smaller ID.
    let (inbound_reconn, _reconn_stopped) = sessions_rev.reserve("peer".into(), false).unwrap();
    let (tx3, _rx3) = mpsc::channel(OUTGOING_CAPACITY);
    assert!(inbound_reconn.register(
        SessionCapabilities::default(),
        tx3,
        Arc::new(SessionActivity::default()),
        false,
        SessionDirection::Inbound,
        "session-000".into(),
        true,
    ));
    assert!(inbound_second_stopped.try_recv().is_ok());
    drop(inbound_second);
    assert_eq!(
        sessions_rev.current_handshake_session_id("peer").as_deref(),
        Some("session-000")
    );

    // 4. Opposite-direction reconnect AFTER the 15s collision window replaces unconditionally.
    tokio::time::advance(SIMULTANEOUS_HANDSHAKE_WINDOW + Duration::from_secs(1)).await;
    let (post_window_out, _pw_stopped) = sessions.reserve("peer".into(), false).unwrap();
    let (tx4, _rx4) = mpsc::channel(OUTGOING_CAPACITY);
    assert!(post_window_out.register(
        SessionCapabilities::default(),
        tx4,
        Arc::new(SessionActivity::default()),
        false,
        SessionDirection::Outbound,
        "session-aaa".into(),
        true,
    ));
    assert!(inbound_stopped.try_recv().is_ok());
    drop(inbound);
    assert_eq!(
        sessions.current_handshake_session_id("peer").as_deref(),
        Some("session-aaa")
    );
    drop(post_window_out);
    drop(inbound_reconn);
}

#[tokio::test]
async fn is_session_alive_probes_heartbeat_ack_and_closes_unresponsive_session() {
    let client = Device::new("client");
    let server = Device::new("server");
    client.pair(&server);
    let server_ws = connector(&server);
    let client_ws = connector(&client);
    let listening = serve(ws_routing(server_ws.clone())).await;

    // 1. Live peer responds to correlated HEARTBEAT with HEARTBEAT_ACK.
    client_ws.connect_now(server.id(), HostAndPort::new(LOOPBACK, listening.port));
    wait_until(|| {
        server_ws.sessions.is_connected(client.id()) && client_ws.sessions.is_connected(server.id())
    })
    .await;
    assert!(
        server_ws
            .sessions
            .is_session_alive_with_timeout(client.id(), Duration::from_secs(2))
            .await
    );
    assert!(server_ws.sessions.is_connected(client.id()));
    client_ws.sessions.stop().await;
    wait_until(|| !server_ws.sessions.is_connected(client.id())).await;

    // 2. Unresponsive socket that ignores HEARTBEAT fails probe and is closed.
    let mut silent = dial(
        listening.port,
        "appInstanceId=client&targetAppInstanceId=server&authVersion=1",
    )
    .await;
    let mut auth = authenticate(&mut silent, &connector(&client), server.id()).await;
    heartbeat_round_trip(&mut silent, &mut auth).await;
    assert!(server_ws.sessions.is_connected(client.id()));

    assert!(
        !server_ws
            .sessions
            .is_session_alive_with_timeout(client.id(), Duration::from_millis(120))
            .await
    );
    wait_until(|| !server_ws.sessions.is_connected(client.id())).await;
    server_ws.sessions.stop().await;
}

#[tokio::test]
async fn is_session_alive_keeps_busy_session_streaming_chunks_when_heartbeat_ack_is_delayed() {
    let client = Device::new("client");
    let server = Device::new("server");
    client.pair(&server);
    let server_ws = connector(&server);
    let listening = serve(ws_routing(server_ws.clone())).await;

    let mut peer_socket = dial(
        listening.port,
        "appInstanceId=client&targetAppInstanceId=server&authVersion=1",
    )
    .await;
    let mut auth = authenticate(&mut peer_socket, &connector(&client), server.id()).await;
    heartbeat_round_trip(&mut peer_socket, &mut auth).await;
    assert!(server_ws.sessions.is_connected(client.id()));

    // Start streaming a 3-chunk envelope without answering the probe's HEARTBEAT_ACK within
    // the 150ms probe window: active inbound chunk traffic proves the link is busy, not dead.
    let probe_sessions = server_ws.sessions.clone();
    let probe = tokio::spawn(async move {
        probe_sessions
            .is_session_alive_with_timeout("client", Duration::from_millis(150))
            .await
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    let mut chunked_hdr = WsEnvelopeHeader::new(message_type::PASTE_PUSH);
    chunked_hdr.has_payload = true;
    chunked_hdr.payload_chunk_count = 3;
    let full_payload = b"chunk-1-chunk-2-chunk-3";
    assert!(auth.sign(&mut chunked_hdr, full_payload));
    peer_socket
        .send(Message::Text(
            serde_json::to_string(&chunked_hdr).unwrap().into(),
        ))
        .await
        .unwrap();
    peer_socket
        .send(Message::Binary(Bytes::from_static(b"chunk-1-")))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    peer_socket
        .send(Message::Binary(Bytes::from_static(b"chunk-2-")))
        .await
        .unwrap();

    assert!(probe.await.unwrap());
    assert!(server_ws.sessions.is_connected(client.id()));

    // Once the peer stops streaming and stays completely silent, the next probe closes it.
    assert!(
        !server_ws
            .sessions
            .is_session_alive_with_timeout(client.id(), Duration::from_millis(120))
            .await
    );
    wait_until(|| !server_ws.sessions.is_connected(client.id())).await;
    server_ws.sessions.stop().await;
}

#[tokio::test]
async fn pending_requests_maps_temporary_ws_paste_errors_as_retriable_and_policy_rejections_terminal()
 {
    use crate::net::client_api::ClientApiError;
    use crate::net::ws::frames::PayloadMode;

    let complete_paste_error = |detail: &str| {
        let pending = PendingRequests::default();
        let (tx, rx) = oneshot::channel();
        let auth = WsAuthenticationContext::new("sess".into(), "local".into(), "peer".into(), {
            let a = Device::new("local");
            let b = Device::new("peer");
            a.pair(&b);
            a.secure_store.get_message_processor("peer").unwrap()
        });
        let mut req_header = WsEnvelopeHeader::new(message_type::PASTE_PUSH);
        req_header.request_id = Some("req-1".into());
        let outgoing = delivery::OutgoingPaste {
            header: req_header,
            payload: b"{}".to_vec(),
            mode: PayloadMode::SingleFrame,
            reply: message_type::PASTE_PUSH_ACK,
            response: tx,
        };
        (pending, auth, outgoing, rx, detail.to_owned())
    };

    for (detail, expected_code) in [
        (WS_PASTE_INGESTION_FAILED_ERROR, Code::SYNC_PASTE_ERROR),
        (WS_NO_SYNC_HANDLER_ERROR, Code::SYNC_PASTE_ERROR),
        (Code::SYNC_PASTE_ERROR.name(), Code::SYNC_PASTE_ERROR),
        (
            "Paste rejected by policy",
            Code::SYNC_PASTE_REJECTED_BY_PEER,
        ),
        (
            Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER.name(),
            Code::SYNC_PASTE_REJECTED_BY_PEER,
        ),
    ] {
        let (mut pending, mut auth, outgoing, rx, detail) = complete_paste_error(detail);
        let _prepared = pending.prepare(&mut auth, outgoing).await.unwrap().unwrap();
        let mut err_header = WsEnvelopeHeader::new(message_type::ERROR);
        err_header.request_id = Some("req-1".into());
        pending.complete(err_header, detail.into_bytes());
        let err = rx.await.unwrap().unwrap_err();
        assert!(
            matches!(err, ClientApiError::Failure(ref f) if f.error_code == expected_code.code()),
            "expected {expected_code:?} for WS error detail, got {err:?}"
        );
    }
}

#[tokio::test]
async fn outbound_plaintext_handshake_rejects_business_frames_after_concurrent_v4_ratchet() {
    use crosspaste_core::paste::{PasteData, PasteItem, PasteType, create};
    use crosspaste_storage::paste::SqlPasteDao;
    use crosspaste_storage::path::UserDataPathProvider;

    use crate::config::AppConfig;
    use crate::net::paste_client::PasteClient;
    use crate::pairing::lock;
    use crate::sync::paste_sync_service::PasteSyncService;

    let client = Device::new("client-interleave");
    let server = Device::new("server-interleave");
    client.pair(&server);

    let temp_dir = tempfile::tempdir().unwrap();
    let paths = Arc::new(UserDataPathProvider::new(temp_dir.path().to_path_buf()));
    let paste_dao = Arc::new(SqlPasteDao::new(
        client.app_info.clone(),
        client.database.clone(),
        paths,
    ));
    let client_sessions = Arc::new(WsSessionManager::default());
    let paste_client = Arc::new(PasteClient::new(
        client.id().to_owned(),
        client.secure_store.clone(),
    ));
    let (paste_sync, _sync_rx) = PasteSyncService::new(
        client.id().to_owned(),
        paste_dao.clone(),
        client.dao.clone(),
        paste_client,
        client_sessions.clone(),
        &AppConfig::default(),
    );
    let client_connector = WsClientConnector::new(
        client.app_info.clone(),
        client.secure_store.clone(),
        client_sessions.clone(),
    )
    .with_paste_sync(Arc::new(paste_sync));
    let server_connector = connector(&server);

    // Deterministic synchronization: pause the mock acceptor right after receiving the client's
    // initial HEARTBEAT so the main task can ratchet the client to Protocol v4 while the client's
    // outbound plaintext handshake is parked waiting for HEARTBEAT_ACK.
    let (heartbeat_seen_tx, heartbeat_seen_rx) = oneshot::channel::<()>();
    let (ratchet_done_tx, ratchet_done_rx) = oneshot::channel::<()>();
    let (server_done_tx, server_done_rx) = oneshot::channel::<()>();
    let heartbeat_seen_tx = Arc::new(Mutex::new(Some(heartbeat_seen_tx)));
    let ratchet_done_rx = Arc::new(tokio::sync::Mutex::new(Some(ratchet_done_rx)));
    let server_done_tx = Arc::new(Mutex::new(Some(server_done_tx)));

    let server_proc = server
        .secure_store
        .get_message_processor(client.id())
        .unwrap();
    let server_id = server.id().to_owned();
    let client_id = client.id().to_owned();
    let router = Router::new().route(
        PATH,
        get(move |ws: WebSocketUpgrade| {
            let server_connector = server_connector.clone();
            let server_proc = server_proc.clone();
            let server_id = server_id.clone();
            let client_id = client_id.clone();
            let heartbeat_seen_tx = heartbeat_seen_tx.clone();
            let ratchet_done_rx = ratchet_done_rx.clone();
            let server_done_tx = server_done_tx.clone();
            async move {
                ws.on_upgrade(move |mut socket| async move {
                    let (session_id, _) = server_connector
                        .authenticate_client(&mut socket, &client_id, &server_proc)
                        .await
                        .unwrap();
                    let mut auth = WsAuthenticationContext::new(
                        session_id,
                        server_id.clone(),
                        client_id.clone(),
                        server_proc,
                    );
                    let (hb_header, hb_payload) = read_envelope(&mut socket, 1)
                        .await
                        .unwrap()
                        .expect("client must send initial HEARTBEAT");
                    assert_eq!(hb_header.kind, message_type::HEARTBEAT);
                    assert!(auth.verify(&hb_header, &hb_payload));

                    // Signal that the client is parked in the handshake heartbeat-wait loop, then
                    // wait until the client has ratcheted this peer to Protocol v4.
                    if let Some(tx) = lock(&heartbeat_seen_tx).take() {
                        let _ = tx.send(());
                    }
                    if let Some(rx) = ratchet_done_rx.lock().await.take() {
                        let _ = rx.await;
                    }

                    // Push a signed plaintext PASTE_PUSH followed by HEARTBEAT_ACK on the still-
                    // unregistered plaintext socket.
                    let item = create::text(
                        Vec::new(),
                        "must-not-be-ingested-after-v4-ratchet".into(),
                        None,
                    );
                    let paste = PasteData {
                        id: 42,
                        app_instance_id: server_id.clone(),
                        hash: item.hash.clone(),
                        size: item.size,
                        paste_type: PasteType::TEXT.code,
                        paste_appear_item: Some(PasteItem::Text(item)),
                        ..PasteData::default()
                    };
                    let payload = serde_json::to_vec(&paste).unwrap();
                    let mut push_header = WsEnvelopeHeader::new(message_type::PASTE_PUSH);
                    push_header.request_id = Some("interleave-push-1".into());
                    let _ =
                        send_envelope(&mut socket, &mut auth, push_header, payload, false).await;
                    let _ =
                        send_heartbeat(&mut socket, &mut auth, message_type::HEARTBEAT_ACK).await;

                    expect_close(&mut socket, close_code::POLICY).await;
                    if let Some(tx) = lock(&server_done_tx).take() {
                        let _ = tx.send(());
                    }
                })
            }
        }),
    );
    let listening = serve(router).await;

    // Start outbound plaintext WebSocket dial while peer is still unratcheted (v3).
    client_connector.connect_now(server.id(), HostAndPort::new(LOOPBACK, listening.port));
    timeout(Duration::from_secs(5), heartbeat_seen_rx)
        .await
        .expect("timed out waiting for client initial heartbeat")
        .unwrap();

    // Concurrently ratchet peer to Protocol v4 and sweep any already-registered plaintext sessions
    // (mirroring server-side `POST /sync/tls/bootstrap/confirm`).
    client
        .secure_store
        .save_peer_tls_pin(
            server.id(),
            server.secure_store.tls_identity().spki_sha256(),
            MAX_TRANSPORT_VERSION,
        )
        .unwrap();
    client_sessions.close_plaintext_peer(server.id());
    let _ = ratchet_done_tx.send(());

    // The client must reject the plaintext PASTE_PUSH during handshake with POLICY close and never
    // register the session or ingest the paste.
    timeout(Duration::from_secs(5), server_done_rx)
        .await
        .expect("timed out waiting for policy close on ratcheted plaintext handshake")
        .unwrap();
    assert!(!client_sessions.is_connected(server.id()));
    assert!(
        paste_dao.get_latest_loaded_paste_data().unwrap().is_none(),
        "PASTE_PUSH received on plaintext handshake after v4 ratchet must not be ingested"
    );

    client_sessions.stop().await;
}
