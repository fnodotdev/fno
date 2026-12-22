use super::*;
use tokio::io::duplex;

async fn pair_up(
    daemon: &Keypair,
    device: &Keypair,
) -> (
    Channel<tokio::io::DuplexStream>,
    Channel<tokio::io::DuplexStream>,
) {
    let (a, b) = duplex(1 << 20);
    let known = device.public;
    let door = tokio::spawn({
        let daemon = daemon.clone();
        async move {
            respond(b, &daemon, |key, _| {
                if *key == known {
                    Ok(())
                } else {
                    Err(Rejection("unknown device".into()))
                }
            })
            .await
        }
    });
    let dev = initiate(a, device, &daemon.public, b"").await.unwrap();
    let (door, ()) = door.await.unwrap().unwrap();
    (dev, door)
}

// AC1-HP: the door opens the exact bytes, a frame past one Noise
// message included, and a second session seals the same frame to
// different ciphertext.
#[tokio::test]
async fn sealed_frame_opens_exactly_and_sessions_differ() {
    let daemon = generate_keypair().unwrap();
    let device = generate_keypair().unwrap();
    let big: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    let (mut dev, mut door) = pair_up(&daemon, &device).await;
    dev.send(&big).await.unwrap();
    assert_eq!(door.recv().await.unwrap(), big);
    door.send(b"{\"id\":1}").await.unwrap();
    assert_eq!(dev.recv().await.unwrap(), b"{\"id\":1}");
    assert_eq!(door.remote_static(), Some(device.public));

    let mut sealed = Vec::new();
    for _ in 0..2 {
        // Both writes are the first transport message (nonce 0), so only
        // the session keys differ between them.
        let (dev, _door) = pair_up(&daemon, &device).await;
        let mut out = vec![0u8; 64];
        let m = dev.noise.state().write_message(b"same", &mut out).unwrap();
        sealed.push(out.get(..m).unwrap().to_vec());
    }
    assert_ne!(sealed.first(), sealed.get(1));
}

// AC2-ERR: a flipped ciphertext byte fails to open and yields nothing;
// an unknown device key is refused with its reason.
#[tokio::test]
async fn flipped_byte_and_unknown_key_are_refused() {
    let daemon = generate_keypair().unwrap();
    let device = generate_keypair().unwrap();
    let (mut dev, mut door) = pair_up(&daemon, &device).await;
    let mut out = vec![0u8; 64];
    let n = dev
        .noise
        .state()
        .write_message(b"\x02\0\0\0{}", &mut out)
        .unwrap();
    *out.get_mut(n - 1).unwrap() ^= 0x01;
    write_msg(&mut dev.stream, out.get(..n).unwrap())
        .await
        .unwrap();
    assert!(matches!(door.recv().await, Err(ChannelError::Noise(_))));

    let stranger = generate_keypair().unwrap();
    let (a, b) = duplex(1 << 16);
    let known = device.public;
    let door = tokio::spawn({
        let daemon = daemon.clone();
        async move {
            respond(b, &daemon, |key, _| {
                if *key == known {
                    Ok(())
                } else {
                    Err(Rejection("unknown device".into()))
                }
            })
            .await
        }
    });
    let dev = initiate(a, &stranger, &daemon.public, b"").await;
    assert!(matches!(dev, Err(ChannelError::Refused(r)) if r == "unknown device"));
    assert!(matches!(door.await.unwrap(), Err(ChannelError::Refused(_))));
}

#[tokio::test]
async fn pairing_both_ends_show_the_same_six_digits() {
    let daemon = generate_keypair().unwrap();
    let device = generate_keypair().unwrap();
    let (client, server) = pair_up(&daemon, &device).await;
    assert_eq!(client.pairing_code(), server.pairing_code());
    assert_eq!(client.pairing_code().len(), 6);
    assert!(client.pairing_code().bytes().all(|b| b.is_ascii_digit()));
}

#[tokio::test]
async fn pending_verdict_is_visible_on_both_channel_ends() {
    for pending in [false, true] {
        let daemon = generate_keypair().unwrap();
        let device = generate_keypair().unwrap();
        let (a, b) = duplex(1 << 20);
        let public = daemon.public;
        let server = tokio::spawn(async move {
            respond_pending(b, &daemon, |_, _| Ok(((), pending)))
                .await
                .unwrap()
                .0
        });
        let client = initiate(a, &device, &public, b"").await.unwrap();
        assert_eq!(client.pending(), pending);
        assert_eq!(server.await.unwrap().pending(), pending);
    }
}
