use super::*;
use crate::session::{self, Command, Event, Options};
use secpar_stream::{
    frame::{self, Codec, FrameHeader},
    Crypt, Dir, Header, Type,
};
use tokio::{
    net::{TcpListener, UdpSocket},
    sync::{mpsc, oneshot},
};
use tokio_rustls::{rustls::pki_types::PrivatePkcs8KeyDer, TlsAcceptor};

/// Exercises the real TLS/WebSocket/UDP path without capturing or controlling this desktop.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn streams_with_packet_loss_and_sends_authenticated_input() {
    tokio::time::timeout(Duration::from_secs(12),async{
        let _=rustls::crypto::ring::default_provider().install_default();
        let rcgen::CertifiedKey{cert,signing_key}=rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let pin:[u8;32]=ring::digest::digest(&ring::digest::SHA256,cert.der()).as_ref().try_into().unwrap();
        let cfg=rustls::ServerConfig::builder().with_no_client_auth().with_single_cert(vec![cert.der().clone()],PrivatePkcs8KeyDer::from(signing_key.serialize_der()).into()).unwrap();
        let accept=TlsAcceptor::from(Arc::new(cfg));let listener=TcpListener::bind("127.0.0.1:0").await.unwrap();let port=listener.local_addr().unwrap().port();
        let udp=UdpSocket::bind("127.0.0.1:0").await.unwrap();let stream_addr=udp.local_addr().unwrap();
        let(tx_ack,rx_ack)=oneshot::channel();
        let server=tokio::spawn(async move{
            let(tcp,_)=listener.accept().await.unwrap();let mut ws=tokio_tungstenite::accept_async(accept.accept(tcp).await.unwrap()).await.unwrap();
            let pair:Value=serde_json::from_str(&ws.next().await.unwrap().unwrap().into_text().unwrap()).unwrap();assert_eq!(pair["t"],"pair");
            let token=base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([17;32]);
            for v in [json!({"t":"paired","pc":{"id":"pc1","name":"Fixture"},"token":token}),json!({"t":"remote","url":"wss://relay.example","dev":"dev1","ticket":token})]{ws.send(Message::text(v.to_string())).await.unwrap();}
            let start:Value=serde_json::from_str(&ws.next().await.unwrap().unwrap().into_text().unwrap()).unwrap();assert_eq!(start["t"],"stream.start");assert_eq!(start["codecs"],json!(["h264"]));
            let crypt=Crypt::new(&[251;32],42);
            ws.send(Message::text(json!({"t":"stream.ready","codec":"h264","w":320,"h":240,"fps":60,"port":stream_addr.port(),"session":42,"key":base64::engine::general_purpose::STANDARD.encode([251;32]),"cands":[stream_addr.to_string()]}).to_string())).await.unwrap();
            ws.send(Message::text(json!({"t":"error","code":"audio_unavailable","of":"stream.start","msg":"Synthetic audio source unavailable"}).to_string())).await.unwrap();
            ws.send(Message::text(json!({"t":"clip","mime":"text/plain","data":"Host clipboard fixture"}).to_string())).await.unwrap();
            let mut b=[0;2048];
            let(n,peer)=udp.recv_from(&mut b).await.unwrap();let(h,probe)=crypt.open(Dir::PhoneToHost,&b[..n]).unwrap();assert_eq!(h.typ,Type::Probe);
            let mut echo=100u64.to_be_bytes().to_vec();echo.extend_from_slice(&probe[..8]);
            let header=Header{typ:Type::Probe,flags:0,k:0,seq:1,frame_id:0,frag:0,count:0};
            udp.send_to(&crypt.seal(Dir::HostToPhone,&header,&echo),peer).await.unwrap();
            let payload=vec![93;7000];let fh=FrameHeader{refresh: false, back: 0, len:7000,capture_us:100,keyframe:true,codec:Codec::H264};
            let audio_header=Header{typ:Type::Audio,seq:2,frame_id:1,..header};
            udp.send_to(&crypt.seal(Dir::HostToPhone,&audio_header,&[0,0,0,0,0,0,0,100,1,2,3]),peer).await.unwrap();
            let mut packets=frame::packetize(7,&fh,&payload,30);packets.remove(0);packets.reverse();
            for(i,(mut h,data))in packets.into_iter().enumerate(){h.seq=i as u32+3;let sealed=crypt.seal(Dir::HostToPhone,&h,&data);udp.send_to(&sealed,peer).await.unwrap();udp.send_to(&sealed,peer).await.unwrap();}
            loop{let(n,_)=udp.recv_from(&mut b).await.unwrap();let Some((h,p))=crypt.open(Dir::PhoneToHost,&b[..n])else{continue;};if h.typ==Type::Input{let input:Value=serde_json::from_slice(&p).unwrap();assert_eq!(input[0]["t"],"key");assert_eq!(input[0]["vk"],65);assert_eq!(input[0]["i"],1);assert_eq!(input[0]["down"],true);tx_ack.send(()).unwrap();break;}}
            let mut copied=false;
            loop{let m=ws.next().await.unwrap().unwrap();if let Message::Text(t)=m{let v:Value=serde_json::from_str(&t).unwrap();
                if v["t"]=="clip" {assert_eq!(v["data"],"Client clipboard fixture");copied=true;}
                if v["t"]=="stream.stop"{assert!(copied,"Client clipboard must use reliable control path");break;}}}
            let _=ws.close(None).await;
        });
        let p=Pairing{name:"Fixture".into(),hosts:vec!["127.0.0.1".into()],port,fingerprint:pin,otp:"once".into(),relay_url:None,pc_id:Some("pc1".into())};
        let c=Connected::pair(p,"Secpar test").await.unwrap();let(tx,rx)=mpsc::channel(8);let(ev_tx,mut ev_rx)=mpsc::channel(8);
        let client=tokio::spawn(session::run(c,Options{discover_public:false,..Default::default()},rx,ev_tx));
        let (mut heard_audio,mut saw_video)=(false,false);
        let (mut audio_notice,mut clipboard,mut negotiated)=(false,false,false);
        loop {
            let event=ev_rx.recv().await.unwrap();
            if let Event::Audio{ref sound,..}=event {assert_eq!(sound.opus,[1,2,3]);heard_audio=true;}
            if let Event::AudioUnavailable(ref msg)=event {assert_eq!(msg,"Synthetic audio source unavailable");audio_notice=true;}
            if let Event::Clipboard(ref text)=event {assert_eq!(text,"Host clipboard fixture");clipboard=true;}
            if let Event::StreamInfo{width,height,fps}=event {assert_eq!((width,height,fps),(320,240,60));negotiated=true;}
            if let Event::Video(frame)=event {assert_eq!(frame.id,7);assert_eq!(frame.data,vec![93;7000]);saw_video=true;}
            // Control uses TLS/WebSocket; media uses UDP. Neither transport
            // orders delivery against the other, even on the loopback device.
            if saw_video && heard_audio && audio_notice && clipboard && negotiated {break;}
        }
        assert!(heard_audio);
        assert!(audio_notice && clipboard && negotiated,"Optional host audio failure must not end video or clipboard delivery");
        tx.send(Command::Clipboard("Client clipboard fixture".into())).await.unwrap();
        tx.send(Command::Input(json!({"t":"key","vk":65,"down":true}))).await.unwrap();rx_ack.await.unwrap();
        tx.send(Command::Stop).await.unwrap();client.await.unwrap().unwrap();server.await.unwrap();
    }).await.expect("Loopback stream must finish promptly");
}

/// A minimized/covered UI must not stop reports/probes or strand compressed video.
#[tokio::test(flavor="multi_thread",worker_threads=2)]
async fn paused_ui_keeps_network_alive_and_recovers_video_at_a_keyframe() {paused_ui(false).await;}
#[tokio::test(flavor="multi_thread",worker_threads=2)]
async fn paused_ui_delivers_video_and_audio_without_waiting_for_a_repaint() {paused_ui(true).await;}
async fn paused_ui(direct:bool) {
    use std::sync::atomic::{AtomicUsize,Ordering};
    tokio::time::timeout(Duration::from_secs(12),async {
        let _=rustls::crypto::ring::default_provider().install_default();
        let rcgen::CertifiedKey{cert,signing_key}=rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let pin:[u8;32]=ring::digest::digest(&ring::digest::SHA256,cert.der()).as_ref().try_into().unwrap();
        let cfg=rustls::ServerConfig::builder().with_no_client_auth().with_single_cert(vec![cert.der().clone()],PrivatePkcs8KeyDer::from(signing_key.serialize_der()).into()).unwrap();
        let accept=TlsAcceptor::from(Arc::new(cfg));
        let listener=TcpListener::bind("127.0.0.1:0").await.unwrap();let port=listener.local_addr().unwrap().port();
        let mut udp=UdpSocket::bind("127.0.0.1:0").await.unwrap();let address=udp.local_addr().unwrap();
        let(rebind_ack,rebound)=oneshot::channel();
        let probes=Arc::new(AtomicUsize::new(0));let observed=probes.clone();
        let audio_packets=Arc::new(AtomicUsize::new(0));let heard=audio_packets.clone();
        let server=tokio::spawn(async move {
            let(tcp,_)=listener.accept().await.unwrap();
            let mut ws=tokio_tungstenite::accept_async(accept.accept(tcp).await.unwrap()).await.unwrap();
            let _=ws.next().await.unwrap().unwrap();
            let token=base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([17;32]);
            for value in [json!({"t":"paired","pc":{"id":"pc1","name":"Fixture"},"token":token}),json!({"t":"remote","url":"wss://relay.example","dev":"dev1","ticket":token})] {
                ws.send(Message::text(value.to_string())).await.unwrap();
            }
            let _=ws.next().await.unwrap().unwrap();
            ws.send(Message::text(json!({"t":"stream.ready","codec":"h264","w":320,"h":240,"fps":60,"port":address.port(),"session":42,"key":base64::engine::general_purpose::STANDARD.encode([251;32]),"cands":[address.to_string()]}).to_string())).await.unwrap();
            let crypt=Crypt::new(&[251;32],42);let mut peer=None;let mut seq=1;let mut id=1;let mut key=true;
            let mut route_ack=Some(rebind_ack);let mut migrating=false;let mut last_auth=std::time::Instant::now();
            let mut bytes=[0u8;2048];let mut tick=tokio::time::interval(Duration::from_millis(20));
            loop {tokio::select! {
                packet=udp.recv_from(&mut bytes)=>{
                    let(n,from)=packet.unwrap();let Some((header,payload))=crypt.open(Dir::PhoneToHost,&bytes[..n])else{continue};peer=Some(from);last_auth=std::time::Instant::now();
                    if header.typ==Type::Probe && payload.len()>=8 {
                        observed.fetch_add(1,Ordering::Relaxed);
                        if migrating {if let Some(ack)=route_ack.take(){let _=ack.send(());}}
                        let mut echo=100u64.to_be_bytes().to_vec();echo.extend_from_slice(&payload[..8]);
                        let h=Header{typ:Type::Probe,flags:0,k:0,seq,frame_id:0,frag:0,count:0};seq+=1;
                        udp.send_to(&crypt.seal(Dir::HostToPhone,&h,&echo),from).await.unwrap();
                    }
                    if header.typ==Type::Idr {key=true;}
                },
                _=tick.tick()=>if let Some(to)=peer {
                    assert!(last_auth.elapsed()<Duration::from_secs(5),"Fixture host timed out waiting for client keepalives");
                    let data=vec![93;128];let fh=FrameHeader{refresh: false, back: 0, len:128,capture_us:id as u64*20000,keyframe:key,codec:Codec::H264};key=false;
                    let audio=Header{typ:Type::Audio,flags:0,k:0,seq,frame_id:id,frag:0,count:0};seq+=1;
                    udp.send_to(&crypt.seal(Dir::HostToPhone,&audio,&[0,0,0,0,0,0,0,100,1,2,3]),to).await.unwrap();
                    for(mut header,data)in frame::packetize(id,&fh,&data,0){header.seq=seq;seq+=1;udp.send_to(&crypt.seal(Dir::HostToPhone,&header,&data),to).await.unwrap();}id+=1;
                },
                message=ws.next()=>{
                    let Some(Ok(Message::Text(text)))=message else{break};
                    let value:Value=serde_json::from_str(&text).unwrap();
                    if value["t"]=="stream.stop" {break;}
                    if value["t"]=="stream.display" && value["id"]=="rebind-fixture" {
                        udp=UdpSocket::bind("127.0.0.1:0").await.unwrap();peer=None;key=true;migrating=true;
                        ws.send(Message::text(json!({"t":"stream.cand","c":udp.local_addr().unwrap().to_string()}).to_string())).await.unwrap();
                    }
                }
            }}
        });
        let pairing=Pairing{name:"Fixture".into(),hosts:vec!["127.0.0.1".into()],port,fingerprint:pin,otp:"once".into(),relay_url:None,pc_id:Some("pc1".into())};
        let connection=Connected::pair(pairing,"Secpar test").await.unwrap();
        let(tx,rx)=mpsc::channel(8);let(events,mut ui)=mpsc::channel(8);
        let video_packets=Arc::new(AtomicUsize::new(0));let decoded=video_packets.clone();
        let video_sink:Option<Arc<dyn Fn(crate::receiver::VideoFrame)+Send+Sync>>=direct.then(||Arc::new(move|frame:crate::receiver::VideoFrame| {
            assert_eq!(frame.data,vec![93;128]);decoded.fetch_add(1,Ordering::Relaxed);
        }) as Arc<dyn Fn(crate::receiver::VideoFrame)+Send+Sync>);
        let client=tokio::spawn(session::run(connection,Options{discover_public:false,clipboard:false,audio:true,audio_sink:Some(Arc::new(move|sound|{
            assert_eq!(sound.opus,[1,2,3]);heard.fetch_add(1,Ordering::Relaxed);
        })),video_sink,..Default::default()},rx,events));
        if direct {while video_packets.load(Ordering::Relaxed)==0 {tokio::task::yield_now().await;}}
        else {loop {if matches!(ui.recv().await,Some(Event::Video(_))){break;}}}
        let video_before=video_packets.load(Ordering::Relaxed);
        let before=probes.load(Ordering::Relaxed);let audio_before=audio_packets.load(Ordering::Relaxed);
        // Leave a full UI queue alone for longer than the Windows host silence timeout.
        tokio::time::sleep(Duration::from_millis(6300)).await;
        let kept_alive=probes.load(Ordering::Relaxed)>=before+2;
        if !kept_alive {
            drop(ui);let _=client.await;let _=server.await;
            panic!("A paused UI blocked authenticated network keepalives");
        }
        assert!(audio_packets.load(Ordering::Relaxed)>audio_before+100,"Audio delivery must continue while UI is paused");
        if direct {
            assert!(video_packets.load(Ordering::Relaxed)>video_before+100,"Video must reach the decoder while UI is paused");
            while let Ok(event)=ui.try_recv(){assert!(!matches!(event,Event::Video(_)),"A direct frame must not also queue on the UI");}
        } else {loop {if let Some(Event::Video(frame))=ui.recv().await {
            if frame.header.keyframe && frame.id>100 {break;}
        }}}
        // A newly advertised path cannot send until the client punches it.
        // Keep the UI paused again while route recovery probes candidates.
        tx.send(Command::Display("rebind-fixture".into())).await.unwrap();
        tokio::time::timeout(Duration::from_secs(4),rebound).await.expect("Client stayed pinned to a dead confirmed route").unwrap();
        tx.send(Command::Stop).await.unwrap();drop(ui);
        let _=client.await.unwrap();server.await.unwrap();
    }).await.expect("Paused-UI stream must recover promptly");
}

/// The path in use goes silent while the other one still answers its tests: the client must look for
/// a route again instead of staying where nothing arrives.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answered_path_tests_do_not_hide_a_dead_path() {
    tokio::time::timeout(Duration::from_secs(12), async {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let rcgen::CertifiedKey { cert, signing_key } = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let pin: [u8; 32] = ring::digest::digest(&ring::digest::SHA256, cert.der()).as_ref().try_into().unwrap();
        let cfg = rustls::ServerConfig::builder().with_no_client_auth().with_single_cert(vec![cert.der().clone()], PrivatePkcs8KeyDer::from(signing_key.serialize_der()).into()).unwrap();
        let accept = TlsAcceptor::from(Arc::new(cfg));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (direct, relay) = (UdpSocket::bind("127.0.0.1:0").await.unwrap(), UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let (direct_at, relay_at) = (direct.local_addr().unwrap(), relay.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(accept.accept(tcp).await.unwrap()).await.unwrap();
            let _ = ws.next().await.unwrap().unwrap();
            let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([17; 32]);
            ws.send(Message::text(json!({"t":"paired","pc":{"id":"pc1","name":"Fixture"},"token":token}).to_string())).await.unwrap();
            let _ = ws.next().await.unwrap().unwrap();
            ws.send(Message::text(json!({"t":"stream.ready","codec":"h264","w":320,"h":240,"fps":60,"port":direct_at.port(),"session":42,"key":base64::engine::general_purpose::STANDARD.encode([251;32]),"cands":[direct_at.to_string()]}).to_string())).await.unwrap();
            ws.send(Message::text(json!({"t":"stream.cand","c":relay_at.to_string()}).to_string())).await.unwrap();
            let crypt = Crypt::new(&[251; 32], 42);
            let (mut seq, mut tests, mut on_relay) = (1, 0, None::<std::time::Instant>);
            let (mut a, mut b) = ([0u8; 2048], [0u8; 2048]);
            loop {
                let (n, from, relayed) = tokio::select! {
                    r = direct.recv_from(&mut a) => { let (n, from) = r.unwrap(); (n, from, false) }
                    r = relay.recv_from(&mut b) => { let (n, from) = r.unwrap(); (n, from, true) }
                };
                let Some((h, p)) = crypt.open(Dir::PhoneToHost, if relayed { &b[..n] } else { &a[..n] }) else { continue };
                if h.typ != Type::Probe {
                    continue;
                }
                let test = h.flags & secpar_stream::header::PATH_TEST != 0;
                // The relay path is up for two seconds after its first packet.
                let dead = on_relay.is_some_and(|t| t.elapsed() > Duration::from_secs(2));
                if relayed && !dead {
                    on_relay.get_or_insert_with(std::time::Instant::now);
                } else if test {
                    // Slow enough that the client doesn't move here by itself.
                    tests += 1;
                    tokio::time::sleep(Duration::from_millis(150)).await;
                } else if !relayed && dead {
                    break;
                } else {
                    continue;
                }
                let mut echo = 100u64.to_be_bytes().to_vec();
                echo.extend_from_slice(&p[..8]);
                let reply = crypt.seal(Dir::HostToPhone, &Header { typ: Type::Probe, flags: h.flags, k: 0, seq, frame_id: 0, frag: 0, count: 0 }, &echo);
                seq += 1;
                if relayed { &relay } else { &direct }.send_to(&reply, from).await.unwrap();
            }
            assert!(tests >= 2, "only {tests} path tests came");
            // Kept open: the client is stopped first.
            ws
        });
        let p = Pairing { name: "Fixture".into(), hosts: vec!["127.0.0.1".into()], port, fingerprint: pin, otp: "once".into(), relay_url: None, pc_id: Some("pc1".into()) };
        let mut c = Connected::pair(p, "Secpar test").await.unwrap();
        c.caps = vec!["pathprobe".into()];
        let (tx, rx) = mpsc::channel(8);
        let (ev_tx, mut ev_rx) = mpsc::channel(8);
        tokio::spawn(async move { while ev_rx.recv().await.is_some() {} });
        let client = tokio::spawn(session::run(c, Options { discover_public: false, ..Default::default() }, rx, ev_tx));
        let ws = tokio::time::timeout(Duration::from_secs(8), server).await.expect("the client stayed on the dead path").unwrap();
        tx.send(Command::Stop).await.unwrap();
        drop(ws);
        let _ = client.await.unwrap();
    })
    .await
    .unwrap();
}

/// Two relayed ways to the computer: the first to answer gets the stream, and the clearly shorter one
/// takes it over. That takes five answered rounds in a row, a second apart, and one late answer starts
/// them over: on a busy machine 8 s was too short for a second try.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_relayed_stream_moves_to_the_shorter_way() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let rcgen::CertifiedKey { cert, signing_key } = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let pin: [u8; 32] = ring::digest::digest(&ring::digest::SHA256, cert.der()).as_ref().try_into().unwrap();
        let cfg = rustls::ServerConfig::builder().with_no_client_auth().with_single_cert(vec![cert.der().clone()], PrivatePkcs8KeyDer::from(signing_key.serialize_der()).into()).unwrap();
        let accept = TlsAcceptor::from(Arc::new(cfg));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (slow, quick) = (UdpSocket::bind("127.0.0.1:0").await.unwrap(), UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let (slow_at, quick_at) = (slow.local_addr().unwrap(), quick.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(accept.accept(tcp).await.unwrap()).await.unwrap();
            let _ = ws.next().await.unwrap().unwrap();
            let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([17; 32]);
            ws.send(Message::text(json!({"t":"paired","pc":{"id":"pc1","name":"Fixture"},"token":token}).to_string())).await.unwrap();
            let _ = ws.next().await.unwrap().unwrap();
            ws.send(Message::text(json!({"t":"stream.ready","codec":"h264","w":320,"h":240,"fps":60,"port":9,"session":42,"key":base64::engine::general_purpose::STANDARD.encode([251;32]),"cands":[]}).to_string())).await.unwrap();
            ws.send(Message::text(json!({"t":"stream.cand","c":slow_at.to_string()}).to_string())).await.unwrap();
            ws.send(Message::text(json!({"t":"stream.cand","c":quick_at.to_string(),"relays":[["192.0.2.1:3478",12]]}).to_string())).await.unwrap();
            let crypt = Crypt::new(&[251; 32], 42);
            let (mut seq, mut tests) = (1, 0);
            let (mut a, mut b) = ([0u8; 2048], [0u8; 2048]);
            loop {
                let (n, from, fast) = tokio::select! {
                    r = slow.recv_from(&mut a) => { let (n, from) = r.unwrap(); (n, from, false) }
                    r = quick.recv_from(&mut b) => { let (n, from) = r.unwrap(); (n, from, true) }
                };
                let Some((h, p)) = crypt.open(Dir::PhoneToHost, if fast { &b[..n] } else { &a[..n] }) else { continue };
                if h.typ != Type::Probe {
                    continue;
                }
                let test = h.flags & secpar_stream::header::PATH_TEST != 0;
                match (fast, test) {
                    // The slow one gets the stream: the other says nothing until it is tested.
                    (true, false) if tests == 0 => continue,
                    (true, false) => break,
                    (true, true) => tests += 1,
                    (false, _) => tokio::time::sleep(Duration::from_millis(40)).await,
                }
                let mut echo = 100u64.to_be_bytes().to_vec();
                echo.extend_from_slice(&p[..8]);
                let reply = crypt.seal(Dir::HostToPhone, &Header { typ: Type::Probe, flags: h.flags, k: 0, seq, frame_id: 0, frag: 0, count: 0 }, &echo);
                seq += 1;
                if fast { &quick } else { &slow }.send_to(&reply, from).await.unwrap();
            }
            assert!(tests >= 5, "it moved after {tests} tests");
            // Kept open: the client is stopped first.
            ws
        });
        let p = Pairing { name: "Fixture".into(), hosts: vec!["127.0.0.1".into()], port, fingerprint: pin, otp: "once".into(), relay_url: None, pc_id: Some("pc1".into()) };
        let mut c = Connected::pair(p, "Secpar test").await.unwrap();
        c.caps = vec!["pathprobe".into(), "relaypaths".into()];
        let (tx, rx) = mpsc::channel(8);
        let (ev_tx, mut ev_rx) = mpsc::channel(8);
        tokio::spawn(async move { while ev_rx.recv().await.is_some() {} });
        let client = tokio::spawn(session::run(c, Options { discover_public: false, ..Default::default() }, rx, ev_tx));
        let ws = tokio::time::timeout(Duration::from_secs(25), server).await.expect("the client stayed on the longer way").unwrap();
        tx.send(Command::Stop).await.unwrap();
        drop(ws);
        let _ = client.await.unwrap();
    })
    .await
    .unwrap();
}

/// No direct way over IPv4: both ends tell their IPv6 addresses, and the stream leaves the relay.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_relayed_stream_moves_to_a_direct_path_over_ipv6() {
    let Ok(quick) = UdpSocket::bind("[::1]:0").await else {
        assert!(std::env::var_os("GITHUB_ACTIONS").is_none(), "this runner has no IPv6, so nothing was tested");
        return;
    };
    tokio::time::timeout(Duration::from_secs(12), async {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let rcgen::CertifiedKey { cert, signing_key } = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let pin: [u8; 32] = ring::digest::digest(&ring::digest::SHA256, cert.der()).as_ref().try_into().unwrap();
        let cfg = rustls::ServerConfig::builder().with_no_client_auth().with_single_cert(vec![cert.der().clone()], PrivatePkcs8KeyDer::from(signing_key.serialize_der()).into()).unwrap();
        let accept = TlsAcceptor::from(Arc::new(cfg));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let slow = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let (slow_at, quick_at) = (slow.local_addr().unwrap(), quick.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(accept.accept(tcp).await.unwrap()).await.unwrap();
            let _ = ws.next().await.unwrap().unwrap();
            let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([17; 32]);
            ws.send(Message::text(json!({"t":"paired","pc":{"id":"pc1","name":"Fixture"},"token":token}).to_string())).await.unwrap();
            let _ = ws.next().await.unwrap().unwrap();
            ws.send(Message::text(json!({"t":"stream.ready","codec":"h264","w":320,"h":240,"fps":60,"port":9,"session":42,"key":base64::engine::general_purpose::STANDARD.encode([251;32]),"cands":[]}).to_string())).await.unwrap();
            ws.send(Message::text(json!({"t":"stream.cand","c":slow_at.to_string()}).to_string())).await.unwrap();
            // The client asks for this way itself.
            let theirs = loop {
                let Message::Text(m) = ws.next().await.unwrap().unwrap() else { continue };
                let v: serde_json::Value = serde_json::from_str(&m).unwrap();
                if v["t"] == "stream.cand" {
                    break v["c"].as_str().unwrap().parse::<std::net::SocketAddr>().unwrap();
                }
            };
            assert!(theirs.is_ipv6());
            ws.send(Message::text(json!({"t":"stream.cand","c":quick_at.to_string(),"public":true}).to_string())).await.unwrap();
            let crypt = Crypt::new(&[251; 32], 42);
            let (mut seq, mut tests) = (1, 0);
            let (mut a, mut b) = ([0u8; 2048], [0u8; 2048]);
            loop {
                let (n, from, fast) = tokio::select! {
                    r = slow.recv_from(&mut a) => { let (n, from) = r.unwrap(); (n, from, false) }
                    r = quick.recv_from(&mut b) => { let (n, from) = r.unwrap(); (n, from, true) }
                };
                let Some((h, p)) = crypt.open(Dir::PhoneToHost, if fast { &b[..n] } else { &a[..n] }) else { continue };
                if h.typ != Type::Probe {
                    continue;
                }
                assert_eq!(from.is_ipv6(), fast);
                let test = h.flags & secpar_stream::header::PATH_TEST != 0;
                match (fast, test) {
                    // The slow one gets the stream: the other says nothing until it is tested.
                    (true, false) if tests == 0 => continue,
                    (true, false) => break,
                    (true, true) => tests += 1,
                    (false, _) => tokio::time::sleep(Duration::from_millis(40)).await,
                }
                let mut echo = 100u64.to_be_bytes().to_vec();
                echo.extend_from_slice(&p[..8]);
                let reply = crypt.seal(Dir::HostToPhone, &Header { typ: Type::Probe, flags: h.flags, k: 0, seq, frame_id: 0, frag: 0, count: 0 }, &echo);
                seq += 1;
                if fast { &quick } else { &slow }.send_to(&reply, from).await.unwrap();
            }
            assert!(tests >= 1, "it moved after {tests} tests");
            // Kept open: the client is stopped first.
            ws
        });
        let p = Pairing { name: "Fixture".into(), hosts: vec!["127.0.0.1".into()], port, fingerprint: pin, otp: "once".into(), relay_url: None, pc_id: Some("pc1".into()) };
        let mut c = Connected::pair(p, "Secpar test").await.unwrap();
        c.caps = vec!["pathprobe".into(), "ipv6".into()];
        c.direct_host = None;
        let (tx, rx) = mpsc::channel(8);
        let (ev_tx, mut ev_rx) = mpsc::channel(8);
        tokio::spawn(async move { while ev_rx.recv().await.is_some() {} });
        let client = tokio::spawn(session::run(c, Options { discover_public: false, ..Default::default() }, rx, ev_tx));
        let ws = tokio::time::timeout(Duration::from_secs(8), server).await.expect("the client stayed on the longer way").unwrap();
        tx.send(Command::Stop).await.unwrap();
        drop(ws);
        let _ = client.await.unwrap();
    })
    .await
    .unwrap();
}

/// The microphone: `dev.start` over the control connection, MIC packets over the encrypted UDP
/// path once the host says `dev.ready`, and a host that stops it ends only the microphone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn microphone_packets_follow_dev_ready_and_a_host_stop_leaves_the_stream_running() {
    tokio::time::timeout(Duration::from_secs(12),async{
        let _=rustls::crypto::ring::default_provider().install_default();
        let rcgen::CertifiedKey{cert,signing_key}=rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let pin:[u8;32]=ring::digest::digest(&ring::digest::SHA256,cert.der()).as_ref().try_into().unwrap();
        let cfg=rustls::ServerConfig::builder().with_no_client_auth().with_single_cert(vec![cert.der().clone()],PrivatePkcs8KeyDer::from(signing_key.serialize_der()).into()).unwrap();
        let accept=TlsAcceptor::from(Arc::new(cfg));let listener=TcpListener::bind("127.0.0.1:0").await.unwrap();let port=listener.local_addr().unwrap().port();
        let udp=UdpSocket::bind("127.0.0.1:0").await.unwrap();let stream_addr=udp.local_addr().unwrap();
        let server=tokio::spawn(async move{
            let(tcp,_)=listener.accept().await.unwrap();let mut ws=tokio_tungstenite::accept_async(accept.accept(tcp).await.unwrap()).await.unwrap();
            let _pair=ws.next().await.unwrap().unwrap();
            let token=base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([17;32]);
            ws.send(Message::text(json!({"t":"paired","pc":{"id":"pc1","name":"Fixture"},"token":token}).to_string())).await.unwrap();
            let start:Value=serde_json::from_str(&ws.next().await.unwrap().unwrap().into_text().unwrap()).unwrap();assert_eq!(start["t"],"stream.start");
            let crypt=Crypt::new(&[7;32],9);
            ws.send(Message::text(json!({"t":"stream.ready","codec":"h264","w":320,"h":240,"fps":60,"port":stream_addr.port(),"session":9,"key":base64::engine::general_purpose::STANDARD.encode([7;32]),"cands":[stream_addr.to_string()]}).to_string())).await.unwrap();
            let mut b=[0;2048];
            let(n,peer)=udp.recv_from(&mut b).await.unwrap();let(_,probe)=crypt.open(Dir::PhoneToHost,&b[..n]).unwrap();
            let mut echo=100u64.to_be_bytes().to_vec();echo.extend_from_slice(&probe[..8]);
            udp.send_to(&crypt.seal(Dir::HostToPhone,&Header{typ:Type::Probe,flags:0,k:0,seq:1,frame_id:0,frag:0,count:0},&echo),peer).await.unwrap();
            loop{let v:Value=serde_json::from_str(&ws.next().await.unwrap().unwrap().into_text().unwrap()).unwrap();if v["t"]=="dev.start"{assert_eq!(v["kind"],"mic");break;}}
            ws.send(Message::text(json!({"t":"dev.ready","kind":"mic"}).to_string())).await.unwrap();
            loop{let(n,_)=udp.recv_from(&mut b).await.unwrap();let Some((h,p))=crypt.open(Dir::PhoneToHost,&b[..n])else{continue};
                if h.typ==Type::Mic{assert_eq!(h.frame_id,3);assert_eq!(p,[0,0,0,0,0,0,0,5,0xF8,0xFF]);break;}}
            ws.send(Message::text(json!({"t":"dev.stop","kind":"mic","code":"not_allowed","msg":"Turned off by the owner"}).to_string())).await.unwrap();
            loop{let m=ws.next().await.unwrap().unwrap();if let Message::Text(t)=m{let v:Value=serde_json::from_str(&t).unwrap();if v["t"]=="stream.stop"{break;}}}
            let _=ws.close(None).await;
        });
        let p=Pairing{name:"Fixture".into(),hosts:vec!["127.0.0.1".into()],port,fingerprint:pin,otp:"once".into(),relay_url:None,pc_id:Some("pc1".into())};
        let c=Connected::pair(p,"Secpar test").await.unwrap();let(tx,rx)=mpsc::channel(8);let(ev_tx,mut ev_rx)=mpsc::channel(8);
        let client=tokio::spawn(session::run(c,Options{discover_public:false,audio:false,..Default::default()},rx,ev_tx));
        loop{if let Event::StreamInfo{..}=ev_rx.recv().await.unwrap(){break;}}
        tx.send(Command::Mic(true)).await.unwrap();
        loop{if let Event::Mic{on,..}=ev_rx.recv().await.unwrap(){assert!(on);break;}}
        let(feed,feed_rx)=mpsc::channel(4);tx.send(Command::MicFeed(feed_rx)).await.unwrap();
        feed.send((3,vec![0,0,0,0,0,0,0,5,0xF8,0xFF])).await.unwrap();
        loop{if let Event::Mic{on,reason}=ev_rx.recv().await.unwrap(){assert!(!on);assert_eq!(reason.as_deref(),Some("Turned off by the owner"));break;}}
        tx.send(Command::Stop).await.unwrap();client.await.unwrap().unwrap();server.await.unwrap();
    }).await.expect("Loopback microphone must finish promptly");
}

/// Frame rate, bitrate and full colour change the running stream on a host that offers it. One that
/// refuses, or never heard of it, starts the stream again.
#[tokio::test(flavor="multi_thread",worker_threads=2)]
async fn rate_and_colour_change_the_running_stream() {
    tokio::time::timeout(Duration::from_secs(12),async {
        let _=rustls::crypto::ring::default_provider().install_default();
        let rcgen::CertifiedKey{cert,signing_key}=rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let pin:[u8;32]=ring::digest::digest(&ring::digest::SHA256,cert.der()).as_ref().try_into().unwrap();
        let cfg=rustls::ServerConfig::builder().with_no_client_auth().with_single_cert(vec![cert.der().clone()],PrivatePkcs8KeyDer::from(signing_key.serialize_der()).into()).unwrap();
        let accept=TlsAcceptor::from(Arc::new(cfg));
        let listener=TcpListener::bind("127.0.0.1:0").await.unwrap();let port=listener.local_addr().unwrap().port();
        let server=tokio::spawn(async move {
            let(tcp,_)=listener.accept().await.unwrap();
            let mut ws=tokio_tungstenite::accept_async(accept.accept(tcp).await.unwrap()).await.unwrap();
            let token=base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([17;32]);
            let mut heard=vec![];
            let mut refuse=false;
            while let Some(Ok(Message::Text(text)))=ws.next().await {
                let v:Value=serde_json::from_str(&text).unwrap();
                let t=v["t"].as_str().unwrap().to_string();
                let ready=|session:u32|json!({"t":"stream.ready","codec":"h264","w":320,"h":240,"fps":v["fps"],"chroma":v["chroma"],"port":9,"session":session,"key":base64::engine::general_purpose::STANDARD.encode([251;32]),"cands":[]});
                let answers=match t.as_str() {
                    "pair"=>vec![json!({"t":"paired","pc":{"id":"pc1","name":"Fixture"},"token":token}),json!({"t":"remote","url":"wss://relay.example","dev":"dev1","ticket":token})],
                    "stream.start"=>vec![ready(if refuse {43} else {42})],
                    "stream.rate" if v["fps"]==90=>{refuse=true;vec![json!({"t":"error","code":"unsupported","of":"stream.rate","msg":"no"})]},
                    "stream.rate"=>vec![ready(42)],
                    _=>vec![],
                };
                for a in answers {ws.send(Message::text(a.to_string())).await.unwrap();}
                if t.starts_with("stream.") {heard.push((t.clone(),v["fps"].as_u64().unwrap_or(0),v["maxKbps"].as_u64().unwrap_or(0),v["chroma"].as_str().unwrap_or("").to_string()));}
            }
            heard
        });
        let p=Pairing{name:"Fixture".into(),hosts:vec!["127.0.0.1".into()],port,fingerprint:pin,otp:"once".into(),relay_url:None,pc_id:Some("pc1".into())};
        let mut c=Connected::pair(p,"Secpar test").await.unwrap();c.caps=vec!["liverate".into()];
        let(tx,rx)=mpsc::channel(8);let(ev_tx,mut ev_rx)=mpsc::channel(64);
        let client=tokio::spawn(session::run(c,Options{discover_public:false,fps:60,max_kbps:20_000,..Default::default()},rx,ev_tx));
        let mut shown=async|want:u32,colour:bool|{let mut full=false;loop{match ev_rx.recv().await.unwrap(){Event::FullColour(on)=>full=on,Event::StreamInfo{fps,..}=>{assert_eq!((fps,full),(want,colour));break;},_=>{}}}};
        shown(60,false).await;
        tx.send(Command::Rate(30,8_000)).await.unwrap();shown(30,false).await;
        tx.send(Command::FullColour(true)).await.unwrap();shown(30,true).await;
        tx.send(Command::Rate(90,8_000)).await.unwrap();shown(90,true).await;
        tx.send(Command::Rate(60,8_000)).await.unwrap();shown(60,true).await;
        tx.send(Command::Stop).await.unwrap();client.await.unwrap().unwrap();
        let heard=server.await.unwrap();
        let heard:Vec<(&str,u64,u64,&str)>=heard.iter().map(|(t,f,k,c)|(t.as_str(),*f,*k,c.as_str())).collect();
        assert_eq!(heard,[("stream.start",60,20_000,""),("stream.rate",30,8_000,""),("stream.rate",30,8_000,"444"),("stream.rate",90,8_000,"444"),
            ("stream.stop",0,0,""),("stream.start",90,8_000,"444"),("stream.stop",0,0,""),("stream.start",60,8_000,"444"),("stream.stop",0,0,"")]);
    }).await.expect("must finish promptly");
}
