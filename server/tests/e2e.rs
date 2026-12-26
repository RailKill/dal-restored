use std::io;
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::Duration;

use dal_servers::net::{read_packet, write_packet, Packet};
use dal_servers::protocol::credentials;
use dal_servers::protocol::{
    OP_GAME_REDIRECT, OP_KEY_EXCHANGE, OP_LOGIN_RESULT, OP_CHAR_LIST_REQ, OP_CHAR_LIST,
    OP_CHAR_CREATE, OP_CHAR_CREATE_RES, OP_CHAR_DELETE, OP_CHAR_DELETE_RES,
    OP_CHALLENGE, OP_ENTER_LOBBY_RES, OP_CREDENTIALS,
    OP_LOBBY_JOIN_REQ, OP_PLAYER_INFO, OP_ROOM_CREATE_REQ, OP_ROOM_CREATE_RES,
    OP_ROOM_ROSTER, OP_ROOM_JOIN_REQ, OP_ROOM_JOIN_RES, OP_ROOM_LIST_REQ,
    OP_WAITING_ROOM_LIST, OP_TIME_LIMIT_REQ, OP_TIME_LIMIT_RES, OP_GAME_START_REQ,
    OP_GAME_START_RES, OP_MAP_SELECT_REQ, OP_MAP_SELECT_RES, OP_CHANGE_TEAM_REQ,
    OP_CHANGE_TEAM_RES, OP_MODIFY_ROOM_REQ, OP_MODIFY_ROOM_RES, OP_SLOT_STATE,
};

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

struct KillOnDrop(Child);
impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn connect_retry(port: u16) -> TcpStream {
    for _ in 0..100 {
        if let Ok(stream) = TcpStream::connect(("127.0.0.1", port)) {
            stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            stream.set_nodelay(true).ok();
            return stream;
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("could not connect to port {port}");
}

fn read_until(stream: &mut TcpStream, opcode: u16) -> io::Result<Packet> {
    for _ in 0..50 {
        let Some(packet) = read_packet(stream)? else {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "closed"));
        };
        if packet.opcode == opcode {
            return Ok(packet);
        }
    }
    Err(io::Error::new(io::ErrorKind::InvalidData, format!("opcode {opcode} not seen")))
}

fn handshake(stream: &mut TcpStream) -> [u8; 4] {
    let packet = read_until(stream, OP_CHALLENGE).unwrap();
    packet.payload[..4].try_into().unwrap()
}

fn login(login_port: u16, user: &str, pass: &str) -> [u8; 16] {
    let mut stream = connect_retry(login_port);
    let challenge = handshake(&mut stream);
    let creds = credentials::encode_credentials(
        user.as_bytes(),
        pass.as_bytes(),
        &challenge,
        &[1, 2, 3, 4],
    );
    write_packet(&mut stream, OP_CREDENTIALS, &creds).unwrap();
    let result = read_until(&mut stream, OP_LOGIN_RESULT).unwrap();
    assert_eq!(result.payload[0], 1, "login should succeed in PERSIST=0");
    let redirect = read_until(&mut stream, OP_GAME_REDIRECT).unwrap();
    assert_eq!(redirect.payload.len(), 51);
    redirect.payload[..16].try_into().unwrap()
}

fn world_connect(world_port: u16, user: &str, token: &[u8; 16]) -> TcpStream {
    let mut stream = connect_retry(world_port);
    let challenge = handshake(&mut stream);
    let kex = credentials::encode_key_exchange(
        user.as_bytes(),
        token,
        &challenge,
        &[5, 6, 7, 8],
    );
    write_packet(&mut stream, OP_KEY_EXCHANGE, &kex).unwrap();
    let enter = read_until(&mut stream, OP_ENTER_LOBBY_RES).unwrap();
    assert_eq!(enter.payload[0], 1, "world session should authenticate");
    stream
}

fn world_chars(stream: &mut TcpStream) -> Vec<String> {
    write_packet(stream, OP_CHAR_LIST_REQ, &[]).unwrap();
    let packet = read_until(stream, OP_CHAR_LIST).unwrap();
    let payload = packet.payload;
    let mut names = Vec::new();
    for i in 0..3 {
        let off = 0x15 + i * 0x47;
        if off + 0x47 > payload.len() {
            break;
        }
        let raw = &payload[off..off + 0x1c];
        let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
        if end > 0 {
            names.push(String::from_utf8_lossy(&raw[..end]).into_owned());
        }
    }
    names
}

fn world_create(stream: &mut TcpStream, user: &str, name: &str) -> bool {
    let mut payload = vec![0u8; 70];
    payload[..user.len()].copy_from_slice(user.as_bytes());
    payload[0x33..0x33 + name.len()].copy_from_slice(name.as_bytes());
    write_packet(stream, OP_CHAR_CREATE, &payload).unwrap();
    read_until(stream, OP_CHAR_CREATE_RES).unwrap().payload[0] == 1
}

fn world_delete(stream: &mut TcpStream, user: &str, name: &str) -> bool {
    let mut payload = vec![0u8; 70];
    payload[..user.len()].copy_from_slice(user.as_bytes());
    payload[0x33..0x33 + name.len()].copy_from_slice(name.as_bytes());
    write_packet(stream, OP_CHAR_DELETE, &payload).unwrap();
    read_until(stream, OP_CHAR_DELETE_RES).unwrap().payload[0] == 1
}

fn game_connect(game_port: u16, user: &str, token: &[u8; 16]) -> TcpStream {
    let mut stream = connect_retry(game_port);
    let challenge = handshake(&mut stream);
    let kex = credentials::encode_key_exchange(
        user.as_bytes(),
        token,
        &challenge,
        &[9, 10, 11, 12],
    );
    write_packet(&mut stream, OP_KEY_EXCHANGE, &kex).unwrap();
    let enter = read_until(&mut stream, OP_ENTER_LOBBY_RES).unwrap();
    assert_eq!(enter.payload[0], 1, "game session should authenticate");
    stream
}

fn game_join_lobby(stream: &mut TcpStream, user: &str, character: &str) {
    let mut payload = vec![0u8; 70];
    payload[..user.len()].copy_from_slice(user.as_bytes());
    payload[0x33..0x33 + character.len()].copy_from_slice(character.as_bytes());
    write_packet(stream, OP_LOBBY_JOIN_REQ, &payload).unwrap();
    let info = read_until(stream, OP_PLAYER_INFO).unwrap();
    assert_eq!(info.payload[0], 1);
    let block = &info.payload[2..];
    assert_eq!(block.len(), 451);
    let name_raw = &block[0x13..0x13 + 0x1c];
    let end = name_raw.iter().position(|&b| b == 0).unwrap_or(name_raw.len());
    assert_eq!(&name_raw[..end], character.as_bytes());
    // PERSIST=0 default CRA = 30000.
    let cra = u64::from_le_bytes(block[0x47..0x4f].try_into().unwrap());
    assert_eq!(cra, 30_000);
}

fn game_create_room(stream: &mut TcpStream, name: &str, mode: u8) -> u16 {
    let mut payload = vec![0u8; 58];
    payload[..name.len()].copy_from_slice(name.as_bytes());
    payload[0x38] = mode;
    write_packet(stream, OP_ROOM_CREATE_REQ, &payload).unwrap();
    let res = read_until(stream, OP_ROOM_CREATE_RES).unwrap();
    assert_eq!(res.payload[0], 1);
    let index = u16::from_le_bytes([res.payload[2], res.payload[3]]);
    let roster = read_until(stream, OP_ROOM_ROSTER).unwrap();
    assert_eq!(roster.payload.len(), 973);
    index
}

#[test]
fn e2e_persist0_login_world_characters_and_real_room() {
    let login_port = free_port();
    let world_port = free_port();
    let game_port = free_port();
    let exe = env!("CARGO_BIN_EXE_dal_all");
    let child = Command::new(exe)
        .args([
            "--persist",
            "0",
            "--login-port",
            &login_port.to_string(),
            "--world-port",
            &world_port.to_string(),
            "--game-port",
            &game_port.to_string(),
            "--admin-login-port",
            "0",
            "--admin-world-port",
            "0",
            "--admin-game-port",
            "0",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn dal_all");
    let _guard = KillOnDrop(child);
    thread::sleep(Duration::from_millis(300));

    // Login as two guests.
    let token_a = login(login_port, "alice", "anything");
    let token_b = login(login_port, "bob", "whatever");

    // World: starter character named after the account, create + delete flow.
    let mut world_a = world_connect(world_port, "alice", &token_a);
    let chars = world_chars(&mut world_a);
    assert_eq!(chars, vec!["alice".to_string()]);
    assert!(world_create(&mut world_a, "alice", "HeroTwo"));
    assert_eq!(world_chars(&mut world_a), vec!["alice".to_string(), "HeroTwo".to_string()]);
    assert!(world_delete(&mut world_a, "alice", "HeroTwo"));
    assert_eq!(world_chars(&mut world_a), vec!["alice".to_string()]);

    let mut world_b = world_connect(world_port, "bob", &token_b);
    assert_eq!(world_chars(&mut world_b), vec!["bob".to_string()]);

    // Game: real shared room across two authenticated connections.
    let mut game_a = game_connect(game_port, "alice", &token_a);
    game_join_lobby(&mut game_a, "alice", "alice");
    let room_index = game_create_room(&mut game_a, "Real Room", 1);

    let mut game_b = game_connect(game_port, "bob", &token_b);
    game_join_lobby(&mut game_b, "bob", "bob");
    let mut join = vec![0u8; 2];
    join.copy_from_slice(&room_index.to_le_bytes());
    write_packet(&mut game_b, OP_ROOM_JOIN_REQ, &join).unwrap();
    let join_res = read_until(&mut game_b, OP_ROOM_JOIN_RES).unwrap();
    assert_eq!(join_res.payload[0], 1);

    // Host should see the second real player in the roster broadcast.
    let roster = read_until(&mut game_a, OP_ROOM_ROSTER).unwrap();
    let text = String::from_utf8_lossy(&roster.payload);
    assert!(text.contains("alice"), "roster missing alice");
    assert!(text.contains("bob"), "roster missing bob");

    // Room list shows the real room with 2 players.
    let mut req = vec![0u8; 4];
    req[0..2].copy_from_slice(&0u16.to_le_bytes());
    req[2..4].copy_from_slice(&0u16.to_le_bytes());
    write_packet(&mut game_b, OP_ROOM_LIST_REQ, &req).unwrap();
    let list = read_until(&mut game_b, OP_WAITING_ROOM_LIST).unwrap();
    let text = String::from_utf8_lossy(&list.payload);
    assert!(text.contains("Real Room"));
}


#[test]
fn e2e_pvp_team_switch_to_pvm_six_player_map_compacts_host() {
    let login_port = free_port();
    let world_port = free_port();
    let game_port = free_port();
    let exe = env!("CARGO_BIN_EXE_dal_all");
    let child = Command::new(exe)
        .args([
            "--persist",
            "0",
            "--login-port",
            &login_port.to_string(),
            "--world-port",
            &world_port.to_string(),
            "--game-port",
            &game_port.to_string(),
            "--admin-login-port",
            "0",
            "--admin-world-port",
            "0",
            "--admin-game-port",
            "0",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn dal_all");
    let _guard = KillOnDrop(child);
    thread::sleep(Duration::from_millis(300));

    let token = login(login_port, "host", "x");
    let _world = world_connect(world_port, "host", &token);
    let mut game = game_connect(game_port, "host", &token);
    game_join_lobby(&mut game, "host", "host");

    let room_index = game_create_room(&mut game, "Switch Room", 0);
    assert_eq!(room_index, 0);

    // Switch to the opposite (second) team in PVP, putting the host at slot 6.
    write_packet(&mut game, OP_CHANGE_TEAM_REQ, &1u16.to_le_bytes()).unwrap();
    let ack = read_until(&mut game, OP_CHANGE_TEAM_RES).unwrap();
    assert_eq!(&ack.payload[..2], &[1, 0]);
    let roster = read_until(&mut game, OP_ROOM_ROSTER).unwrap();
    assert_eq!(roster.payload[0x3D + 6 * 5], 2);
    assert_eq!(roster.payload[0x3D + 0 * 5], 0);

    // Modify the waiting room to PVM. Default PVM map 5 still has 12 slots,
    // so the host remains in second-team slot 6.
    let mut modify = vec![0u8; 58];
    modify[0x38] = 1; // PVM
    write_packet(&mut game, OP_MODIFY_ROOM_REQ, &modify).unwrap();
    let modify_res = read_until(&mut game, OP_MODIFY_ROOM_RES).unwrap();
    assert_eq!(&modify_res.payload[..2], &[1, 0]);
    let modify_map = read_until(&mut game, OP_MAP_SELECT_RES).unwrap();
    assert_eq!(&modify_map.payload[..4], &[1, 0, 5, 0]);
    let modify_roster = read_until(&mut game, OP_ROOM_ROSTER).unwrap();
    assert_eq!(modify_roster.payload[0x34], 1); // PVM
    assert_eq!(modify_roster.payload[0x38], 12);
    let _ = read_until(&mut game, OP_SLOT_STATE).unwrap();

    // Select Road to the Kingdom (map 7, 6 players). The host must be moved
    // into the visible first team and no occupied slot may remain >= 6.
    write_packet(&mut game, OP_MAP_SELECT_REQ, &7u16.to_le_bytes()).unwrap();
    let map_ack = read_until(&mut game, OP_MAP_SELECT_RES).unwrap();
    assert_eq!(&map_ack.payload[..4], &[1, 0, 7, 0]);
    let roster = read_until(&mut game, OP_ROOM_ROSTER).unwrap();
    assert_eq!(roster.payload[0x34], 1);
    assert_eq!(u16::from_le_bytes(roster.payload[0x35..0x37].try_into().unwrap()), 7);
    assert_eq!(roster.payload[0x38], 6);
    assert_eq!(roster.payload[0x3D], 2);
    let record0 = 0x79;
    assert_eq!(&roster.payload[record0 + 0x13..record0 + 0x13 + 4], b"host");
    for slot in 1..6 {
        assert_eq!(roster.payload[0x3D + slot * 5], 0);
    }
    for slot in 6..12 {
        assert_eq!(roster.payload[0x3D + slot * 5], 1);
    }
    let state = read_until(&mut game, OP_SLOT_STATE).unwrap();
    assert_eq!(state.payload[0], 2);
    assert!(state.payload[5..30].iter().step_by(5).all(|&occ| occ == 0));
    assert!(state.payload[30..].iter().step_by(5).all(|&occ| occ == 1));

    // Starting on the six-player map now succeeds.
    write_packet(&mut game, OP_GAME_START_REQ, &[0u8; 4]).unwrap();
    let start = read_until(&mut game, OP_GAME_START_RES).unwrap();
    assert_eq!(&start.payload[..4], &[1, 0, 7, 0]);
}

#[test]
fn e2e_room_number_time_limit_and_random_map_defaults() {
    let login_port = free_port();
    let world_port = free_port();
    let game_port = free_port();
    let exe = env!("CARGO_BIN_EXE_dal_all");
    let child = Command::new(exe)
        .args([
            "--persist",
            "0",
            "--login-port",
            &login_port.to_string(),
            "--world-port",
            &world_port.to_string(),
            "--game-port",
            &game_port.to_string(),
            "--admin-login-port",
            "0",
            "--admin-world-port",
            "0",
            "--admin-game-port",
            "0",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn dal_all");
    let _guard = KillOnDrop(child);
    thread::sleep(Duration::from_millis(300));

    let token = login(login_port, "pvpuser", "x");
    let _world = world_connect(world_port, "pvpuser", &token);
    let mut game = game_connect(game_port, "pvpuser", &token);
    game_join_lobby(&mut game, "pvpuser", "pvpuser");

    // New PVP room: room_number header is 0-based (client shows 001),
    // default map_id is 0 (Random Map), time_limit_index starts at 0.
    let mut payload = vec![0u8; 58];
    payload[..8].copy_from_slice(b"pvp room");
    payload[0x38] = 0; // Siege PVP
    write_packet(&mut game, OP_ROOM_CREATE_REQ, &payload).unwrap();
    let res = read_until(&mut game, OP_ROOM_CREATE_RES).unwrap();
    assert_eq!(res.payload[0], 1);
    assert_eq!(u16::from_le_bytes([res.payload[2], res.payload[3]]), 0);
    let roster = read_until(&mut game, OP_ROOM_ROSTER).unwrap();
    assert_eq!(u32::from_le_bytes(roster.payload[0..4].try_into().unwrap()), 0);
    assert_eq!(u16::from_le_bytes(roster.payload[0x35..0x37].try_into().unwrap()), 0);
    assert_eq!(u16::from_le_bytes(roster.payload[0x3A..0x3C].try_into().unwrap()), 0);

    // 2017 time limit select -> 3017 ack with same index + refreshed 1007.
    write_packet(&mut game, OP_TIME_LIMIT_REQ, &2u16.to_le_bytes()).unwrap();
    let ack = read_until(&mut game, OP_TIME_LIMIT_RES).unwrap();
    assert_eq!(&ack.payload[..4], &[1, 0, 2, 0]);
    let roster2 = read_until(&mut game, OP_ROOM_ROSTER).unwrap();
    assert_eq!(u16::from_le_bytes(roster2.payload[0x3A..0x3C].try_into().unwrap()), 2);

    // Select First Blood (1), then Change Team: server must send 3011 with
    // the current map_id before the refreshed 1007 so the client's map
    // dropdown does not reset to Random Map.
    write_packet(&mut game, OP_MAP_SELECT_REQ, &1u16.to_le_bytes()).unwrap();
    let _ = read_until(&mut game, OP_MAP_SELECT_RES).unwrap();
    write_packet(&mut game, OP_CHANGE_TEAM_REQ, &1u16.to_le_bytes()).unwrap();
    let _ = read_until(&mut game, OP_CHANGE_TEAM_RES).unwrap();
    let map_ack = read_until(&mut game, OP_MAP_SELECT_RES).unwrap();
    assert_eq!(&map_ack.payload[..4], &[1, 0, 1, 0]);
    let roster3 = read_until(&mut game, OP_ROOM_ROSTER).unwrap();
    assert_eq!(u16::from_le_bytes(roster3.payload[0x35..0x37].try_into().unwrap()), 1);

    // Back to Random Map before game start.
    write_packet(&mut game, OP_MAP_SELECT_REQ, &0u16.to_le_bytes()).unwrap();
    let _ = read_until(&mut game, OP_MAP_SELECT_RES).unwrap();

    // Game start resolves Random Map (0) to a concrete PVP map 1..=4.
    write_packet(&mut game, OP_GAME_START_REQ, &[0u8; 4]).unwrap();
    let start = read_until(&mut game, OP_GAME_START_RES).unwrap();
    assert_eq!(start.payload[0], 1);
    let resolved = u16::from_le_bytes([start.payload[2], start.payload[3]]);
    assert!((1..=4).contains(&resolved), "resolved map_id was {resolved}");
}
