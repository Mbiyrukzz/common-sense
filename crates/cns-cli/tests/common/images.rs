//! An image goes through a service into a database, and back out.

use std::path::Path;
use std::process::Stdio;

use super::start;

const PROGRAM: &str = r#"import std/http
import std/sql

struct Album: http.Service {
    db: sql.Database

    fn answer(self, request: http.Request) -> http.Response {
        return match find(self.db, request) {
            Ok(response) => response
            Err(error) => http.text(500, "${error}")
        }
    }
}

struct Picture: sql.Row { kind: String, data: Bytes, small: Option<Bytes> }

fn tables() -> List<Sql> {
    return [sql"create table pictures (name NAME primary key, kind NAME not null, data COLUMN not null, small COLUMN)REST"]
}

fn find(db: sql.Database, request: http.Request) -> Result<http.Response, sql.Error> {
    let name = request.part(1)
    if request.is("PUT", "/pictures/_") {
        let kind = match request.header("content-type") { Some(kind) => kind, None => "?" }
        let small: Option<Bytes> = if request.bytes().len() < 10 { None } else { Some(request.bytes().slice(0, 10)) }
        db.run(sql"insert into pictures (name, kind, data, small) values (${name}, ${kind}, ${request.bytes()}, ${small})")?
        return Ok(http.Response.new(201))
    }
    let found: Option<Picture> = db.first(sql"select kind, data, small from pictures where name = ${name}")?
    let picture = match found { Some(picture) => picture, None => return Ok(http.Response.new(404)) }
    let is_there = match picture.small { Some(small) => picture.data.starts_with(small), None => picture.data.len() < 10 }
    return Ok(if is_there { http.bytes(200, picture.kind, picture.data) } else { http.text(500, "they differ") })
}

fn send(what: String, request: http.Request) -> Bytes {
    match http.send(request, Duration.seconds(30)) {
        Ok(answer) => {
            print("${what} ${answer.status} ${answer.bytes().len()} ${answer.body.len()}")
            return answer.bytes()
        }
        Err(error) => print("${what} ${error}")
    }
    return "".to_bytes()
}

fn count(found: Result<Option<Int>, sql.Error>) -> String {
    return match found {
        Ok(found) => match found { Some(count) => "${count}", None => "nothing" }
        Err(error) => "${error}"
    }
}

fn main() -> Result<Int, FileError> {
    let db = match OPEN { Ok(db) => db, Err(error) => { print(error); return Ok(1) } }
    let image = File.read_bytes("image.png")?
    var every: List<UInt8> = []
    for i in 0..256 { every.push(to_uint8(i)) }
    scope {
        var settings = http.Settings.new(PORT)
        settings.max_body = 2097152
        let server = spawn http.serve_with(settings, Album { db: db })
        sleep(Duration.milliseconds(1))
        let names = ["image", "every", "nothing", "zero"]
        for i, data in [image, every.to_bytes(), "".to_bytes(), "\0".to_bytes()] {
            let url = "http://127.0.0.1:PORT/pictures/${names[i]}"
            let _ = send("put", http.Request.new("PUT", url).with_bytes("image/png", data))
            let back = send("get", http.Request.new("GET", url))
            print("${names[i]} ${back == data}")
            print(count(db.first(sql"select count(*) from pictures where data = ${data}")))
            print(count(db.first(sql"select count(*) from pictures where data in ${[data, "?".to_bytes()]}")))
            if i == 0 { File.write_bytes("back.png", back)? }
        }
        server.cancel()
    }
    let none: List<Bytes> = []
    print(count(db.first(sql"select count(*) from pictures where data in ${none}")))
    print(count(db.first(sql"select count(*) from pictures where small is null")))
    return Ok(0)
}
"#;

/// Nothing here is a real image but the start. The rest is what a wrong form of it would change: all
/// bytes, all pairs of them, and what is no UTF-8.
fn image() -> Vec<u8> {
    let mut image = b"\x89PNG\r\n\x1a\n".to_vec();
    for first in 0..=u8::MAX {
        image.extend((0..=u8::MAX).flat_map(|second| [first, second]));
    }
    image.resize(1_500_000, b'\\');
    image
}

/// Runs the program with `open` as the call that opens the database, and with columns of this type.
/// `simulated` is for options such as `--seed`, with which it does the same but writes no files.
pub fn check(name: &str, open: &str, column: &str, simulated: &[&str]) {
    let dir = start::place().join(name);
    // Left over from the last time.
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port().to_string();
    drop(taken);
    let (text, rest) = match column {
        "blob" => ("text", " strict"),
        "bytea" => ("text", ""),
        _ => ("varchar(50)", ""),
    };
    let source = PROGRAM
        .replace("PORT", &port)
        .replace("OPEN", open)
        .replace("COLUMN", column)
        .replace("NAME", text)
        .replace("REST", rest);
    std::fs::write(dir.join("main.cns"), source).unwrap();
    std::fs::write(dir.join("image.png"), image()).unwrap();

    let mut command = start::cns(&dir, &[&["run", "main.cns"], simulated].concat());
    let output = command.stdin(Stdio::null()).output().unwrap();
    let (out, err) = (as_text(&output.stdout), as_text(&output.stderr));
    let expected = "put 201 0 0\nget 200 1500000 0\nimage true\n1\n1\n\
                    put 201 0 0\nget 200 256 0\nevery true\n1\n1\n\
                    put 201 0 0\nget 200 0 0\nnothing true\n1\n1\n\
                    put 201 0 0\nget 200 1 1\nzero true\n1\n1\n\
                    0\n2\n";
    assert_eq!(
        (output.status.code(), out.as_str()),
        (Some(0), expected),
        "{name}: {err}"
    );
    if simulated.is_empty() {
        assert_eq!(err, format!("Listening on http://127.0.0.1:{port}\n"));
        assert!(read(&dir, "back.png") == image(), "{name}: they differ");
    }
}

fn read(dir: &Path, name: &str) -> Vec<u8> {
    std::fs::read(dir.join(name)).unwrap()
}

fn as_text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}
