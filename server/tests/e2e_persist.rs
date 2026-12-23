use std::io;
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dal_servers::admin::AdminClient;
use dal_servers::net::{read_packet, write_packet, Packet};
use dal_servers::protocol::credentials;
use dal_servers::protocol::{
    OP_CHAR_CREATE, OP_CHAR_CREATE_RES, OP_CHAR_DELETE, OP_CHAR_DELETE_RES, OP_CHAR_LIST,
    OP_CHAR_LIST_REQ, OP_CHALLENGE, OP_CREDENTIALS, OP_ENTER_LOBBY_RES, OP_GAME_REDIRECT,
    OP_KEY_EXCHANGE, OP_LOGIN_RESULT, OP_LOBBY_JOIN_REQ, OP_PLAYER_INFO, OP_ROOM_CREATE_REQ,
    OP_ROOM_CREATE_RES, OP_ROOM_ROSTER,
};
use serde_json::json;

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
    for _ in 0..150 {
        if let Ok(stream) = TcpStream::connect(("127.0.0.1", port)) {
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            stream.set_nodelay(true).ok();
            return stream;
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("could not connect to port {port}");
}

fn wait_admin(port: u16) {
    for _ in 0..150 {
        if let Ok(stream) = TcpStream::connect(("127.0.0.1", port)) {
            drop(stream);
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("admin port {port} not ready");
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
    Err(io::Error::new(io::ErrorKind::InvalidData, "opcode not seen"))
}

fn handshake(stream: &mut TcpStream) -> [u8; 4] {
    let packet = read_until(stream, OP_CHALLENGE).unwrap();
    packet.payload[..4].try_into().unwrap()
}

fn try_login(login_port: u16, user: &str, pass: &str) -> Option<[u8; 16]> {
    let mut stream = connect_retry(login_port);
    let challenge = handshake(&mut stream);
    let creds =
        credentials::encode_credentials(user.as_bytes(), pass.as_bytes(), &challenge, &[1, 2, 3, 4]);
    write_packet(&mut stream, OP_CREDENTIALS, &creds).unwrap();
    let result = read_until(&mut stream, OP_LOGIN_RESULT).unwrap();
    if result.payload[0] != 1 {
        return None;
    }
    let redirect = read_until(&mut stream, OP_GAME_REDIRECT).unwrap();
    Some(redirect.payload[..16].try_into().unwrap())
}

fn world_connect(world_port: u16, user: &str, token: &[u8; 16]) -> TcpStream {
    let mut stream = connect_retry(world_port);
    let challenge = handshake(&mut stream);
    let kex =
        credentials::encode_key_exchange(user.as_bytes(), token, &challenge, &[5, 6, 7, 8]);
    write_packet(&mut stream, OP_KEY_EXCHANGE, &kex).unwrap();
    let enter = read_until(&mut stream, OP_ENTER_LOBBY_RES).unwrap();
    assert_eq!(enter.payload[0], 1);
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

fn world_op(stream: &mut TcpStream, opcode: u16, user: &str, name: &str, expect: u16) -> bool {
    let mut payload = vec![0u8; 70];
    payload[..user.len()].copy_from_slice(user.as_bytes());
    payload[0x33..0x33 + name.len()].copy_from_slice(name.as_bytes());
    write_packet(stream, opcode, &payload).unwrap();
    read_until(stream, expect).unwrap().payload[0] == 1
}

fn game_lobby(stream: &mut TcpStream, user: &str, char_name: &str) -> u64 {
    let mut payload = vec![0u8; 70];
    payload[..user.len()].copy_from_slice(user.as_bytes());
    payload[0x33..0x33 + char_name.len()].copy_from_slice(char_name.as_bytes());
    write_packet(stream, OP_LOBBY_JOIN_REQ, &payload).unwrap();
    let info = read_until(stream, OP_PLAYER_INFO).unwrap();
    let block = &info.payload[2..];
    u64::from_le_bytes(block[0x47..0x4f].try_into().unwrap())
}

#[test]
fn e2e_persist1_argon2_admin_and_split_servers() {
    let login_port = free_port();
    let world_port = free_port();
    let game_port = free_port();
    let admin_login = free_port();
    let admin_world = free_port();
    let admin_game = free_port();
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let db_path = std::env::temp_dir().join(format!("dal_e2e_{stamp}.sqlite"));
    let db_url = db_path.display().to_string();

    let spawn = |exe: &str, port: u16, admin_port: u16| {
        Command::new(exe)
            .args([
                port.to_string(),
                "--persist".to_string(),
                "1".to_string(),
                "--db-url".to_string(),
                db_url.clone(),
                "--admin-port".to_string(),
                admin_port.to_string(),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn server")
    };
    let login = spawn(env!("CARGO_BIN_EXE_login_server"), login_port, admin_login);
    wait_admin(admin_login);
    let world = spawn(env!("CARGO_BIN_EXE_world_server"), world_port, admin_world);
    wait_admin(admin_world);
    let game = spawn(env!("CARGO_BIN_EXE_game_server"), game_port, admin_game);
    wait_admin(admin_game);
    let _login = KillOnDrop(login);
    let _world = KillOnDrop(world);
    let _game = KillOnDrop(game);

    // Admin registration on the login service.
    let login_admin = AdminClient::new(format!("127.0.0.1:{admin_login}"), None);
    let created = login_admin
        .command(json!({"cmd":"create_user","username":"alice","password":"correct horse"}))
        .unwrap();
    assert_eq!(created["ok"], true, "{created}");
    let dup = login_admin
        .command(json!({"cmd":"create_user","username":"alice","password":"x"}))
        .unwrap();
    assert_eq!(dup["ok"], false);

    // Wrong password rejected; correct password accepted via Argon2id.
    assert!(try_login(login_port, "alice", "wrong").is_none());
    assert!(try_login(login_port, "nobody", "x").is_none());
    let token = try_login(login_port, "alice", "correct horse").expect("login");

    // PERSIST=1 starts with zero characters; create + delete works.
    let mut world_stream = world_connect(world_port, "alice", &token);
    assert!(world_chars(&mut world_stream).is_empty());
    assert!(world_op(
        &mut world_stream,
        OP_CHAR_CREATE,
        "alice",
        "AliceMain",
        OP_CHAR_CREATE_RES
    ));
    assert_eq!(world_chars(&mut world_stream), vec!["AliceMain".to_string()]);
    assert!(world_op(
        &mut world_stream,
        OP_CHAR_DELETE,
        "alice",
        "AliceMain",
        OP_CHAR_DELETE_RES
    ));
    assert!(world_chars(&mut world_stream).is_empty());
    assert!(world_op(
        &mut world_stream,
        OP_CHAR_CREATE,
        "alice",
        "AliceMain",
        OP_CHAR_CREATE_RES
    ));

    // World admin profile command updates the persisted character.
    let world_admin = AdminClient::new(format!("127.0.0.1:{admin_world}"), None);
    let set = world_admin
        .command(json!({"cmd":"set_cra","username":"alice","amount":50000}))
        .unwrap();
    assert_eq!(set["ok"], true, "{set}");
    assert_eq!(set["data"]["updated"], 1);

    // Game connection authenticates with the same session token and sees
    // the updated profile.
    let mut game_stream = connect_retry(game_port);
    let challenge = handshake(&mut game_stream);
    let kex =
        credentials::encode_key_exchange(b"alice", &token, &challenge, &[9, 10, 11, 12]);
    write_packet(&mut game_stream, OP_KEY_EXCHANGE, &kex).unwrap();
    let enter = read_until(&mut game_stream, OP_ENTER_LOBBY_RES).unwrap();
    assert_eq!(enter.payload[0], 1);
    assert_eq!(game_lobby(&mut game_stream, "alice", "AliceMain"), 50_000);

    // Real room creation still works with persisted profiles.
    let mut room = vec![0u8; 58];
    room[..8].copy_from_slice(b"PVM Test");
    room[0x38] = 1;
    write_packet(&mut game_stream, OP_ROOM_CREATE_REQ, &room).unwrap();
    let res = read_until(&mut game_stream, OP_ROOM_CREATE_RES).unwrap();
    assert_eq!(res.payload[0], 1);
    let roster = read_until(&mut game_stream, OP_ROOM_ROSTER).unwrap();
    assert!(String::from_utf8_lossy(&roster.payload).contains("AliceMain"));

    let game_admin = AdminClient::new(format!("127.0.0.1:{admin_game}"), None);
    let rooms = game_admin.command(json!({"cmd":"list_rooms"})).unwrap();
    assert_eq!(rooms["ok"], true);
    assert_eq!(rooms["data"]["rooms"].as_array().unwrap().len(), 1);

    let _ = std::fs::remove_file(&db_path);
}
