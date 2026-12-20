//! The XDG desktop portal file chooser over D-Bus.
//!
//! The GUI crate carries no D-Bus dependency, so this module speaks the small
//! part of the D-Bus wire protocol the portal needs itself: connect to the
//! session bus, authenticate, call `org.freedesktop.portal.FileChooser`, and
//! wait for the `org.freedesktop.portal.Request.Response` signal.
//!
//! Keeping the call and the wait on one live connection matters: the portal
//! ties a request to the bus name that made the call, and cancels the request
//! (destroying its Response) as soon as that name disappears. A one-shot
//! `gdbus call` exits immediately, so its request was already dead when the
//! user closed the dialog, and the app waited forever for a signal that could
//! never arrive. The connection here stays open until the dialog answers,
//! times out, or the portal goes away.
//!
//! Only the interactive GUI reaches this module; scripted, headless, agent
//! and test runs use the in-app selector.

use std::path::Path;
use std::time::Duration;

/// What the chooser is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Open,
    Save,
}

/// One `org.freedesktop.portal.Request.Response` signal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    /// 0 success, 1 user cancelled, 2 other error.
    pub code: u32,
    /// `uris` from the results table (file URIs, usually one).
    pub uris: Vec<String>,
}

/// Whether the session bus has a desktop portal.
pub fn available() -> bool {
    #[cfg(unix)]
    {
        imp::Session::connect()
            .map(|mut session| session.available(Duration::from_secs(2)))
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// Runs the portal chooser and waits for its Response. The bool says whether a
/// dialog was actually requested (a request handle came back): when it was,
/// the caller must not open a second chooser for the same action.
pub fn choose(
    kind: Kind,
    start: Option<&Path>,
    title: &str,
    timeout: Duration,
) -> (Option<Response>, bool) {
    #[cfg(unix)]
    {
        let Ok(mut session) = imp::Session::connect() else {
            return (None, false);
        };
        session.choose(kind, start, title, timeout)
    }
    #[cfg(not(unix))]
    {
        let _ = (kind, start, title, timeout);
        (None, false)
    }
}

#[cfg(unix)]
mod imp {
    use super::{Kind, Response};
    use std::io::{self, Read, Write};
    use std::os::unix::net::UnixStream;
    use std::path::Path;
    use std::time::{Duration, Instant};

    const METHOD_CALL: u8 = 1;
    const METHOD_RETURN: u8 = 2;
    const ERROR: u8 = 3;
    const SIGNAL: u8 = 4;

    const F_PATH: u8 = 1;
    const F_INTERFACE: u8 = 2;
    const F_MEMBER: u8 = 3;
    const F_ERROR_NAME: u8 = 4;
    const F_REPLY_SERIAL: u8 = 5;
    const F_DESTINATION: u8 = 6;
    const F_SENDER: u8 = 7;
    const F_SIGNATURE: u8 = 8;

    const PORTAL_DEST: &str = "org.freedesktop.portal.Desktop";
    const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
    const REQUEST_INTERFACE: &str = "org.freedesktop.portal.Request";

    #[derive(Debug)]
    enum WaitError {
        Timeout,
        Closed,
        Wire(String),
        Io(io::Error),
    }

    impl std::fmt::Display for WaitError {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                WaitError::Timeout => write!(formatter, "timeout"),
                WaitError::Closed => write!(formatter, "connection closed"),
                WaitError::Wire(detail) => write!(formatter, "bad message: {detail}"),
                WaitError::Io(error) => write!(formatter, "{error}"),
            }
        }
    }

    impl From<io::Error> for WaitError {
        fn from(error: io::Error) -> Self {
            Self::Io(error)
        }
    }

    impl From<WaitError> for io::Error {
        fn from(error: WaitError) -> Self {
            match error {
                WaitError::Io(error) => error,
                other => io::Error::other(other.to_string()),
            }
        }
    }

    // -------------------------------------------------------------- writing

    /// Writes D-Bus values. Alignments are relative to the start of the
    /// buffer, so a buffer must start at an 8-byte boundary of the message
    /// (the header field array, a header field value or the body all do).
    #[derive(Default)]
    struct Writer {
        buf: Vec<u8>,
    }

    impl Writer {
        fn align(&mut self, n: usize) {
            while self.buf.len() % n != 0 {
                self.buf.push(0);
            }
        }
        fn byte(&mut self, value: u8) {
            self.buf.push(value);
        }
        fn u32(&mut self, value: u32) {
            self.align(4);
            self.buf.extend_from_slice(&value.to_le_bytes());
        }
        fn string(&mut self, text: &str) {
            self.align(4);
            self.buf.extend_from_slice(&(text.len() as u32).to_le_bytes());
            self.buf.extend_from_slice(text.as_bytes());
            self.buf.push(0);
        }
        fn signature(&mut self, sig: &str) {
            self.buf.push(sig.len() as u8);
            self.buf.extend_from_slice(sig.as_bytes());
            self.buf.push(0);
        }
        fn patch_u32(&mut self, at: usize, value: u32) {
            self.buf[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        /// Starts an array of `element` alignment: the length placeholder
        /// followed by the padding before the first element. Returns where
        /// the element data starts (the length excludes that padding).
        fn array_begin(&mut self, element_alignment: usize) -> (usize, usize) {
            self.align(4);
            let length_at = self.buf.len();
            self.buf.extend_from_slice(&[0; 4]);
            self.align(element_alignment);
            (length_at, self.buf.len())
        }
        fn array_end(&mut self, length_at: usize, begin: usize) {
            let length = (self.buf.len() - begin) as u32;
            self.patch_u32(length_at, length);
        }
    }

    // -------------------------------------------------------------- reading

    struct Cursor<'a> {
        data: &'a [u8],
        pos: usize,
        le: bool,
    }

    impl<'a> Cursor<'a> {
        fn new(data: &'a [u8], le: bool) -> Self {
            Self { data, pos: 0, le }
        }
        fn remaining(&self) -> usize {
            self.data.len() - self.pos
        }
        fn take(&mut self, n: usize) -> Result<&'a [u8], WaitError> {
            if self.remaining() < n {
                return Err(WaitError::Wire(format!(
                    "short message: want {n} at {} of {}",
                    self.pos,
                    self.data.len()
                )));
            }
            let slice = &self.data[self.pos..self.pos + n];
            self.pos += n;
            Ok(slice)
        }
        fn align(&mut self, n: usize) -> Result<(), WaitError> {
            let pad = (n - self.pos % n) % n;
            self.take(pad)?;
            Ok(())
        }
        fn u8(&mut self) -> Result<u8, WaitError> {
            Ok(self.take(1)?[0])
        }
        fn u32(&mut self) -> Result<u32, WaitError> {
            self.align(4)?;
            let bytes = self.take(4)?;
            let array = [bytes[0], bytes[1], bytes[2], bytes[3]];
            Ok(if self.le {
                u32::from_le_bytes(array)
            } else {
                u32::from_be_bytes(array)
            })
        }
        fn u64(&mut self) -> Result<u64, WaitError> {
            self.align(8)?;
            let bytes = self.take(8)?;
            let mut array = [0u8; 8];
            array.copy_from_slice(bytes);
            Ok(if self.le {
                u64::from_le_bytes(array)
            } else {
                u64::from_be_bytes(array)
            })
        }
        fn string(&mut self) -> Result<&'a str, WaitError> {
            self.align(4)?;
            let len = self.u32()? as usize;
            let bytes = self.take(len)?;
            self.take(1)?;
            std::str::from_utf8(bytes).map_err(|_| WaitError::Wire("non-UTF-8 string".into()))
        }
        fn signature(&mut self) -> Result<&'a str, WaitError> {
            let len = self.u8()? as usize;
            let bytes = self.take(len)?;
            self.take(1)?;
            std::str::from_utf8(bytes).map_err(|_| WaitError::Wire("non-UTF-8 signature".into()))
        }
    }

    /// Splits the first complete type off a D-Bus signature.
    fn first_type(sig: &str) -> Option<(&str, &str)> {
        let bytes = sig.as_bytes();
        let first = *bytes.first()?;
        let end = match first {
            b'y' | b'b' | b'n' | b'q' | b'i' | b'u' | b'x' | b't' | b'd' | b's' | b'o'
            | b'g' | b'h' | b'v' => 1,
            b'a' => 1 + first_type(&sig[1..])?.0.len(),
            b'(' | b'{' => {
                let close = if first == b'(' { b')' } else { b'}' };
                let mut depth = 0usize;
                let mut end = None;
                for (index, byte) in bytes.iter().enumerate() {
                    if *byte == first {
                        depth += 1;
                    } else if *byte == close {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(index + 1);
                            break;
                        }
                    }
                }
                end?
            }
            _ => return None,
        };
        Some((&sig[..end], &sig[end..]))
    }

    fn align_of(sig: &str) -> usize {
        match sig.as_bytes().first() {
            Some(b'y' | b'g' | b'v') => 1,
            Some(b'n' | b'q') => 2,
            Some(b'b' | b'i' | b'u' | b's' | b'o' | b'a' | b'h') => 4,
            Some(b'x' | b't' | b'd' | b'(' | b'{') => 8,
            _ => 1,
        }
    }

    fn skip_value(cursor: &mut Cursor<'_>, sig: &str) -> Result<(), WaitError> {
        let (kind, _) = first_type(sig)
            .ok_or_else(|| WaitError::Wire(format!("bad signature {sig:?}")))?;
        match kind.as_bytes()[0] {
            b'y' => {
                cursor.u8()?;
            }
            b'b' | b'u' | b'i' | b'h' => {
                cursor.u32()?;
            }
            b'n' | b'q' => {
                cursor.align(2)?;
                cursor.take(2)?;
            }
            b'x' | b't' | b'd' => {
                cursor.u64()?;
            }
            b's' | b'o' => {
                cursor.string()?;
            }
            b'g' => {
                cursor.signature()?;
            }
            b'v' => {
                let inner = cursor.signature()?.to_owned();
                skip_value(cursor, &inner)?;
            }
            b'a' => {
                let inner = &kind[1..];
                cursor.align(4)?;
                let len = cursor.u32()? as usize;
                cursor.align(align_of(inner))?;
                let end = cursor.pos + len;
                while cursor.pos < end {
                    skip_value(cursor, inner)?;
                }
            }
            b'(' => {
                cursor.align(8)?;
                let mut fields = &kind[1..kind.len() - 1];
                while !fields.is_empty() {
                    let (field, next) = first_type(fields)
                        .ok_or_else(|| WaitError::Wire("bad struct".into()))?;
                    skip_value(cursor, field)?;
                    fields = next;
                }
            }
            b'{' => {
                cursor.align(8)?;
                let inner = &kind[1..kind.len() - 1];
                let (key, value) = first_type(inner)
                    .ok_or_else(|| WaitError::Wire("bad dict".into()))?;
                skip_value(cursor, key)?;
                skip_value(cursor, value)?;
            }
            _ => return Err(WaitError::Wire(format!("unsupported type {kind:?}"))),
        }
        Ok(())
    }

    // -------------------------------------------------------------- messages

    #[derive(Clone, Debug, Default)]
    struct Message {
        msg_type: u8,
        /// The incoming serial; only the mock portal's replies read it.
        #[cfg_attr(not(test), allow(dead_code))]
        serial: u32,
        path: Option<String>,
        interface: Option<String>,
        member: Option<String>,
        error_name: Option<String>,
        reply_serial: Option<u32>,
        sender: Option<String>,
        signature: String,
        body: Vec<u8>,
        le: bool,
    }

    impl Message {
        fn body_cursor(&self) -> Cursor<'_> {
            Cursor::new(&self.body, self.le)
        }
        fn error_text(&self) -> String {
            let mut cursor = self.body_cursor();
            cursor.string().map(str::to_owned).unwrap_or_default()
        }
    }

    fn message(msg_type: u8, flags: u8, serial: u32, fields: &Writer, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 + fields.buf.len() + 8 + body.len());
        out.push(b'l');
        out.push(msg_type);
        out.push(flags);
        out.push(1);
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&serial.to_le_bytes());
        out.extend_from_slice(&(fields.buf.len() as u32).to_le_bytes());
        out.extend_from_slice(&fields.buf);
        while out.len() % 8 != 0 {
            out.push(0);
        }
        out.extend_from_slice(body);
        out
    }

    fn field(writer: &mut Writer, code: u8, sig: &str, value: impl FnOnce(&mut Writer)) {
        writer.align(8);
        writer.byte(code);
        writer.signature(sig);
        value(writer);
    }

    // -------------------------------------------------------------- connection

    /// Where the session bus listens. Only the unix transports are used.
    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Address {
        Path(String),
        Abstract(String),
    }

    fn percent_decode(text: &str) -> String {
        let bytes = text.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index] == b'%' && index + 2 < bytes.len() {
                if let Ok(hex) = std::str::from_utf8(&bytes[index + 1..index + 3]) {
                    if let Ok(value) = u8::from_str_radix(hex, 16) {
                        out.push(value);
                        index += 3;
                        continue;
                    }
                }
            }
            out.push(bytes[index]);
            index += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    /// The first usable unix address of a D-Bus address list.
    fn parse_address(address: &str) -> Option<Address> {
        for entry in address.split(';') {
            let mut parts = entry.splitn(2, ':');
            let transport = parts.next()?;
            let rest = parts.next().unwrap_or("");
            if transport != "unix" {
                continue;
            }
            let mut path = None;
            let mut abstract_name = None;
            let mut runtime = false;
            for pair in rest.split(',') {
                let mut kv = pair.splitn(2, '=');
                let key = kv.next().unwrap_or("");
                let value = kv.next().unwrap_or("");
                match key {
                    "path" => path = Some(percent_decode(value)),
                    "abstract" => abstract_name = Some(percent_decode(value)),
                    "runtime" if value == "yes" => runtime = true,
                    _ => {}
                }
            }
            if let Some(path) = path {
                return Some(Address::Path(path));
            }
            if let Some(name) = abstract_name {
                return Some(Address::Abstract(name));
            }
            if runtime {
                if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
                    return Some(Address::Path(
                        Path::new(&dir).join("bus").to_string_lossy().into_owned(),
                    ));
                }
            }
        }
        None
    }

    impl Address {
        fn connect(&self) -> io::Result<UnixStream> {
            match self {
                Address::Path(path) => UnixStream::connect(path),
                Address::Abstract(name) => {
                    #[cfg(target_os = "linux")]
                    {
                        use std::os::linux::net::SocketAddrExt;
                        let addr =
                            std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes())?;
                        UnixStream::connect_addr(&addr)
                    }
                    #[cfg(not(target_os = "linux"))]
                    {
                        let _ = name;
                        Err(io::Error::new(
                            io::ErrorKind::Unsupported,
                            "abstract sockets need Linux",
                        ))
                    }
                }
            }
        }
    }

    fn current_uid() -> u32 {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata("/proc/self")
            .or_else(|_| std::fs::metadata("."))
            .map(|meta| meta.uid())
            .unwrap_or(0)
    }

    fn hex(text: &[u8]) -> String {
        text.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn read_auth_line(stream: &mut UnixStream, deadline: Instant) -> io::Result<String> {
        let mut line = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "auth timeout"));
            }
            stream.set_read_timeout(Some(left))?;
            let mut byte = [0u8; 1];
            match stream.read(&mut byte) {
                Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "auth EOF")),
                Ok(_) => {
                    if byte[0] == b'\n' {
                        line.pop();
                        return Ok(String::from_utf8_lossy(&line).into_owned());
                    }
                    line.push(byte[0]);
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) =>
                {
                    if Instant::now() >= deadline {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "auth timeout"));
                    }
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// One authenticated connection to the session bus.
    struct Connection {
        stream: UnixStream,
        serial: u32,
    }

    impl Connection {
        fn connect(address: &Address) -> io::Result<Self> {
            let mut stream = address.connect()?;
            let deadline = Instant::now() + Duration::from_secs(5);
            stream.set_read_timeout(Some(Duration::from_secs(5)))?;
            let uid = current_uid().to_string();
            stream.write_all(b"\0AUTH EXTERNAL ")?;
            stream.write_all(hex(uid.as_bytes()).as_bytes())?;
            stream.write_all(b"\r\n")?;
            let reply = read_auth_line(&mut stream, deadline)?;
            if !reply.starts_with("OK ") {
                return Err(io::Error::other(format!("bus auth refused: {reply}")));
            }
            stream.write_all(b"BEGIN\r\n")?;
            let mut connection = Self { stream, serial: 0 };
            let serial = connection.send_call(
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "Hello",
                "",
                &[],
            )?;
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let message = connection.read_message(deadline)?;
                if message.msg_type == METHOD_RETURN && message.reply_serial == Some(serial) {
                    break;
                }
                if message.msg_type == ERROR && message.reply_serial == Some(serial) {
                    return Err(io::Error::other(format!(
                        "Hello failed: {}",
                        message.error_text()
                    )));
                }
            }
            Ok(connection)
        }

        fn next_serial(&mut self) -> u32 {
            self.serial = self.serial.wrapping_add(1);
            if self.serial == 0 {
                self.serial = 1;
            }
            self.serial
        }

        fn send_call(
            &mut self,
            destination: &str,
            path: &str,
            interface: &str,
            member: &str,
            signature: &str,
            body: &[u8],
        ) -> io::Result<u32> {
            let serial = self.next_serial();
            let mut fields = Writer::default();
            field(&mut fields, F_PATH, "o", |writer| writer.string(path));
            field(&mut fields, F_INTERFACE, "s", |writer| {
                writer.string(interface)
            });
            field(&mut fields, F_MEMBER, "s", |writer| writer.string(member));
            field(&mut fields, F_DESTINATION, "s", |writer| {
                writer.string(destination)
            });
            if !signature.is_empty() {
                field(&mut fields, F_SIGNATURE, "g", |writer| {
                    writer.signature(signature)
                });
            }
            self.stream
                .write_all(&message(METHOD_CALL, 0, serial, &fields, body))?;
            self.stream.flush()?;
            Ok(serial)
        }

        #[cfg(test)]
        fn send_reply(
            &mut self,
            reply_to: &Message,
            signature: &str,
            body: &[u8],
        ) -> io::Result<u32> {
            let serial = self.next_serial();
            let mut fields = Writer::default();
            field(&mut fields, F_REPLY_SERIAL, "u", |writer| {
                writer.u32(reply_to.serial)
            });
            field(&mut fields, F_DESTINATION, "s", |writer| {
                writer.string(reply_to.sender.as_deref().unwrap_or(""))
            });
            if !signature.is_empty() {
                field(&mut fields, F_SIGNATURE, "g", |writer| {
                    writer.signature(signature)
                });
            }
            self.stream
                .write_all(&message(METHOD_RETURN, 1, serial, &fields, body))?;
            Ok(serial)
        }

        #[cfg(test)]
        fn send_signal(
            &mut self,
            path: &str,
            interface: &str,
            member: &str,
            signature: &str,
            body: &[u8],
        ) -> io::Result<u32> {
            let serial = self.next_serial();
            let mut fields = Writer::default();
            field(&mut fields, F_PATH, "o", |writer| writer.string(path));
            field(&mut fields, F_INTERFACE, "s", |writer| {
                writer.string(interface)
            });
            field(&mut fields, F_MEMBER, "s", |writer| writer.string(member));
            if !signature.is_empty() {
                field(&mut fields, F_SIGNATURE, "g", |writer| {
                    writer.signature(signature)
                });
            }
            self.stream
                .write_all(&message(SIGNAL, 0, serial, &fields, body))?;
            Ok(serial)
        }

        fn call(
            &mut self,
            destination: &str,
            path: &str,
            interface: &str,
            member: &str,
            signature: &str,
            body: &[u8],
            timeout: Duration,
        ) -> Result<Message, WaitError> {
            let serial =
                self.send_call(destination, path, interface, member, signature, body)?;
            let deadline = Instant::now() + timeout;
            loop {
                let message = self.read_message(deadline)?;
                if message.reply_serial == Some(serial) {
                    return Ok(message);
                }
            }
        }

        fn add_match(&mut self, rule: &str, timeout: Duration) -> Result<(), WaitError> {
            let mut body = Writer::default();
            body.string(rule);
            let reply = self.call(
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "AddMatch",
                "s",
                &body.buf,
                timeout,
            )?;
            if reply.msg_type == ERROR {
                return Err(WaitError::Wire(reply.error_text()));
            }
            Ok(())
        }

        fn read_exact_deadline(
            &mut self,
            buf: &mut [u8],
            deadline: Instant,
        ) -> Result<(), WaitError> {
            let mut filled = 0;
            while filled < buf.len() {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(WaitError::Timeout);
                }
                self.stream.set_read_timeout(Some(left))?;
                match self.stream.read(&mut buf[filled..]) {
                    Ok(0) => return Err(WaitError::Closed),
                    Ok(read) => filled += read,
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ) =>
                    {
                        return Err(WaitError::Timeout)
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(error) => return Err(WaitError::Io(error)),
                }
            }
            Ok(())
        }

        fn read_message(&mut self, deadline: Instant) -> Result<Message, WaitError> {
            let mut fixed = [0u8; 16];
            self.read_exact_deadline(&mut fixed, deadline)?;
            let le = match fixed[0] {
                b'l' => true,
                b'B' => false,
                other => return Err(WaitError::Wire(format!("bad endianness {other}"))),
            };
            let msg_type = fixed[1];
            let word = |at: usize| {
                let bytes = [fixed[at], fixed[at + 1], fixed[at + 2], fixed[at + 3]];
                if le {
                    u32::from_le_bytes(bytes)
                } else {
                    u32::from_be_bytes(bytes)
                }
            };
            let body_len = word(4) as usize;
            let serial = word(8);
            let fields_len = word(12) as usize;
            if body_len > 64 << 20 || fields_len > 1 << 20 {
                return Err(WaitError::Wire("oversized message".into()));
            }
            let mut fields = vec![0u8; fields_len];
            self.read_exact_deadline(&mut fields, deadline)?;
            let padding = (8 - (16 + fields_len) % 8) % 8;
            if padding > 0 {
                let mut pad = [0u8; 8];
                self.read_exact_deadline(&mut pad[..padding], deadline)?;
            }
            let mut body = vec![0u8; body_len];
            self.read_exact_deadline(&mut body, deadline)?;
            let mut message = Message {
                msg_type,
                serial,
                body,
                le,
                ..Message::default()
            };
            let mut cursor = Cursor::new(&fields, le);
            while cursor.remaining() > 0 {
                cursor.align(8)?;
                if cursor.remaining() == 0 {
                    break;
                }
                let code = cursor.u8()?;
                let sig = cursor.signature()?.to_owned();
                match code {
                    F_PATH => message.path = Some(cursor.string()?.to_owned()),
                    F_INTERFACE => message.interface = Some(cursor.string()?.to_owned()),
                    F_MEMBER => message.member = Some(cursor.string()?.to_owned()),
                    F_ERROR_NAME => message.error_name = Some(cursor.string()?.to_owned()),
                    F_REPLY_SERIAL => message.reply_serial = Some(cursor.u32()?),
                    F_DESTINATION => {
                        cursor.string()?;
                    }
                    F_SENDER => message.sender = Some(cursor.string()?.to_owned()),
                    F_SIGNATURE => message.signature = cursor.signature()?.to_owned(),
                    _ => skip_value(&mut cursor, &sig)?,
                }
            }
            Ok(message)
        }
    }

    // -------------------------------------------------------------- the chooser

    fn next_token() -> String {
        use std::sync::atomic::{AtomicU32, Ordering};
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        format!(
            "rosm_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        )
    }

    fn option_string(writer: &mut Writer, key: &str, value: &str) {
        writer.align(8);
        writer.string(key);
        writer.signature("s");
        writer.string(value);
    }

    fn option_bool(writer: &mut Writer, key: &str, value: bool) {
        writer.align(8);
        writer.string(key);
        writer.signature("b");
        writer.u32(u32::from(value));
    }

    /// Appends the `a{sv}` options for one OpenFile/SaveFile request to the
    /// message body (the body writer keeps the message alignment).
    fn options(writer: &mut Writer, kind: Kind, start: Option<&Path>, token: &str) {
        let (length_at, begin) = writer.array_begin(8);
        option_string(writer, "handle_token", token);
        option_bool(writer, "modal", true);
        if let Some(directory) = start {
            writer.align(8);
            writer.string("current_folder");
            writer.signature("ay");
            let mut text = directory.to_string_lossy().into_owned();
            if !text.ends_with('/') {
                text.push('/');
            }
            writer.align(4);
            writer
                .buf
                .extend_from_slice(&(text.len() as u32).to_le_bytes());
            writer.buf.extend_from_slice(text.as_bytes());
        }
        if kind == Kind::Open {
            // The selector opens OSM, GPX, session, style and media files; the
            // filters only group them, "All files" stays available.
            let filters: &[(&str, &[&str])] = &[
                (
                    "OSM files",
                    &["*.osm", "*.pbf", "*.xml", "*.gz", "*.bz2", "*.jos", "*.joz"],
                ),
                ("GPX tracks", &["*.gpx"]),
                ("ROSM sessions and styles", &["*.rosmsession", "*.mapcss"]),
                (
                    "Photos and audio",
                    &["*.png", "*.jpg", "*.jpeg", "*.wav", "*.flac", "*.ogg"],
                ),
                ("All files", &["*"]),
            ];
            writer.align(8);
            writer.string("filters");
            writer.signature("a(sa(us))");
            let (outer_at, outer_begin) = writer.array_begin(8);
            for (name, patterns) in filters {
                writer.align(8);
                writer.string(name);
                let (inner_at, inner_begin) = writer.array_begin(8);
                for pattern in *patterns {
                    writer.align(8);
                    writer.u32(0);
                    writer.string(pattern);
                }
                writer.array_end(inner_at, inner_begin);
            }
            writer.array_end(outer_at, outer_begin);
        }
        writer.array_end(length_at, begin);
    }

    fn response_of(message: &Message) -> Option<(String, Response)> {
        if message.msg_type != SIGNAL
            || message.interface.as_deref() != Some(REQUEST_INTERFACE)
            || message.member.as_deref() != Some("Response")
        {
            return None;
        }
        let path = message.path.clone()?;
        let mut cursor = message.body_cursor();
        let code = cursor.u32().ok()?;
        let mut uris = Vec::new();
        let dict_len = cursor.u32().ok()? as usize;
        cursor.align(8).ok()?;
        let end = cursor.pos + dict_len;
        while cursor.pos < end {
            cursor.align(8).ok()?;
            let key = cursor.string().ok()?;
            let sig = cursor.signature().ok()?.to_owned();
            if key == "uris" && sig == "as" {
                cursor.align(4).ok()?;
                let array_len = cursor.u32().ok()? as usize;
                cursor.align(4).ok()?;
                let array_end = cursor.pos + array_len;
                while cursor.pos < array_end {
                    uris.push(cursor.string().ok()?.to_owned());
                }
            } else {
                skip_value(&mut cursor, &sig).ok()?;
            }
        }
        Some((path, Response { code, uris }))
    }

    /// The portal session: one live connection for the whole dialog.
    pub(super) struct Session {
        connection: Connection,
    }

    impl Session {
        pub(super) fn connect() -> io::Result<Self> {
            let address = std::env::var("DBUS_SESSION_BUS_ADDRESS")
                .ok()
                .and_then(|text| parse_address(&text))
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, "no session bus address")
                })?;
            Self::connect_to_address(&address)
        }

        fn connect_to_address(address: &Address) -> io::Result<Self> {
            Ok(Self {
                connection: Connection::connect(address)?,
            })
        }

        #[cfg(test)]
        fn connect_to(address: &str) -> io::Result<Self> {
            let address = parse_address(address)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "bad bus address"))?;
            Self::connect_to_address(&address)
        }

        /// Whether the session bus has the desktop portal service.
        pub(super) fn available(&mut self, timeout: Duration) -> bool {
            let mut body = Writer::default();
            body.string(PORTAL_DEST);
            match self.connection.call(
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "NameHasOwner",
                "s",
                &body.buf,
                timeout,
            ) {
                Ok(reply) if reply.msg_type == METHOD_RETURN => reply
                    .body_cursor()
                    .u32()
                    .map(|value| value != 0)
                    .unwrap_or(false),
                _ => false,
            }
        }

        pub(super) fn choose(
            &mut self,
            kind: Kind,
            start: Option<&Path>,
            title: &str,
            timeout: Duration,
        ) -> (Option<Response>, bool) {
            let setup = Duration::from_secs(5);
            let rule =
                "type='signal',interface='org.freedesktop.portal.Request',member='Response'";
            if self.connection.add_match(rule, setup).is_err() {
                return (None, false);
            }
            let rule = "type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='org.freedesktop.portal.Desktop'";
            if self.connection.add_match(rule, setup).is_err() {
                return (None, false);
            }
            let token = next_token();
            let mut body = Writer::default();
            body.string("");
            body.string(title);
            options(&mut body, kind, start, &token);
            let method = match kind {
                Kind::Open => "OpenFile",
                Kind::Save => "SaveFile",
            };
            let Ok(serial) = self.connection.send_call(
                PORTAL_DEST,
                PORTAL_PATH,
                "org.freedesktop.portal.FileChooser",
                method,
                "ssa{sv}",
                &body.buf,
            ) else {
                return (None, false);
            };
            let mut queued: Vec<(String, Response)> = Vec::new();
            let reply_deadline = Instant::now() + Duration::from_secs(30);
            let request = loop {
                let message = match self.connection.read_message(reply_deadline) {
                    Ok(message) => message,
                    Err(error) => {
                        eprintln!("file chooser: no answer from the portal: {error}");
                        return (None, false);
                    }
                };
                if message.reply_serial == Some(serial) {
                    if message.msg_type != METHOD_RETURN {
                        eprintln!(
                            "file chooser: the portal refused the request: {}: {}",
                            message.error_name.as_deref().unwrap_or("error"),
                            message.error_text()
                        );
                        return (None, false);
                    }
                    let mut cursor = message.body_cursor();
                    match cursor.string() {
                        Ok(path) => break path.to_owned(),
                        Err(error) => {
                            eprintln!("file chooser: bad request handle: {error}");
                            return (None, false);
                        }
                    }
                } else if let Some((path, response)) = response_of(&message) {
                    queued.push((path, response));
                }
            };
            if let Some((_, response)) = queued.iter().find(|(path, _)| *path == request) {
                return (Some(response.clone()), true);
            }
            let deadline = Instant::now() + timeout;
            loop {
                match self.connection.read_message(deadline) {
                    Ok(message) => {
                        if let Some((path, response)) = response_of(&message) {
                            if path == request {
                                return (Some(response), true);
                            }
                        } else if message.msg_type == SIGNAL
                            && message.interface.as_deref() == Some("org.freedesktop.DBus")
                            && message.member.as_deref() == Some("NameOwnerChanged")
                        {
                            let mut cursor = message.body_cursor();
                            let (Ok(name), Ok(_old), Ok(new)) =
                                (cursor.string(), cursor.string(), cursor.string())
                            else {
                                continue;
                            };
                            if name == PORTAL_DEST && new.is_empty() {
                                // The portal went away; its dialog did too.
                                return (None, true);
                            }
                        }
                    }
                    Err(WaitError::Timeout) => {
                        self.close_request(&request);
                        return (None, true);
                    }
                    Err(_) => return (None, true),
                }
            }
        }

        /// Asks the portal to close a request that never answered. Best
        /// effort: some portal versions (the LXQt one) export no Request
        /// object at all, so the dialog can outlive this call.
        fn close_request(&mut self, request: &str) {
            let Ok(serial) = self.connection.send_call(
                PORTAL_DEST,
                request,
                REQUEST_INTERFACE,
                "Close",
                "",
                &[],
            ) else {
                return;
            };
            let deadline = Instant::now() + Duration::from_secs(2);
            while let Ok(message) = self.connection.read_message(deadline) {
                // A portal without a Request object answers the call with an
                // error; there is nothing more to wait for then.
                if message.reply_serial == Some(serial) {
                    return;
                }
                if let Some((path, _)) = response_of(&message) {
                    if path == request {
                        return;
                    }
                }
            }
        }
    }

    // -------------------------------------------------------------- tests

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::process::{Child, Command, Stdio};

        #[test]
        fn session_bus_addresses_are_parsed() {
            assert_eq!(
                parse_address("unix:path=/run/user/1000/bus"),
                Some(Address::Path("/run/user/1000/bus".to_owned()))
            );
            assert_eq!(
                parse_address("unix:path=/tmp/a%20b/bus,guid=abc"),
                Some(Address::Path("/tmp/a b/bus".to_owned()))
            );
            assert_eq!(
                parse_address("unix:abstract=/tmp/dbus-abc,guid=x"),
                Some(Address::Abstract("/tmp/dbus-abc".to_owned()))
            );
            assert_eq!(
                parse_address("tcp:host=localhost,port=1;unix:path=/run/bus"),
                Some(Address::Path("/run/bus".to_owned()))
            );
            assert_eq!(parse_address("tcp:host=localhost,port=1"), None);
            assert_eq!(parse_address(""), None);
        }

        #[test]
        fn a_written_message_reads_back() {
            let (mut sender, receiver) = UnixStream::pair().expect("socket pair");
            let mut fields = Writer::default();
            field(&mut fields, F_PATH, "o", |writer| writer.string("/r/1"));
            field(&mut fields, F_INTERFACE, "s", |writer| {
                writer.string("org.freedesktop.portal.Request")
            });
            field(&mut fields, F_MEMBER, "s", |writer| writer.string("Response"));
            field(&mut fields, F_SIGNATURE, "g", |writer| {
                writer.signature("ua{sv}")
            });
            let body = response_body(1, &[]);
            let bytes = message(SIGNAL, 0, 7, &fields, &body);
            sender.write_all(&bytes).expect("write");
            let mut connection = Connection {
                stream: receiver,
                serial: 0,
            };
            let read = connection
                .read_message(Instant::now() + Duration::from_secs(1))
                .expect("message");
            assert_eq!(read.msg_type, SIGNAL);
            assert_eq!(read.serial, 7);
            assert_eq!(read.path.as_deref(), Some("/r/1"));
            assert_eq!(read.member.as_deref(), Some("Response"));
            let (path, response) = response_of(&read).expect("a response");
            assert_eq!(path, "/r/1");
            assert_eq!(response.code, 1);
            assert!(response.uris.is_empty());
        }

        #[test]
        fn a_response_carries_its_uris() {
            let body = response_body(0, &["file:///home/user/My%20map.osm"]);
            let message = Message {
                msg_type: SIGNAL,
                serial: 8,
                path: Some("/r/2".to_owned()),
                interface: Some(REQUEST_INTERFACE.to_owned()),
                member: Some("Response".to_owned()),
                signature: "ua{sv}".to_owned(),
                body,
                le: true,
                ..Message::default()
            };
            let (_, response) = response_of(&message).expect("a response");
            assert_eq!(response.code, 0);
            assert_eq!(response.uris, ["file:///home/user/My%20map.osm"]);
        }

        #[test]
        fn the_options_encode_the_token_filters_and_start_folder() {
            let mut body = Writer::default();
            body.string("");
            body.string("Open file");
            options(
                &mut body,
                Kind::Open,
                Some(Path::new("/home/user/maps")),
                "token_1",
            );
            let mut cursor = Cursor::new(&body.buf, true);
            assert_eq!(cursor.string().unwrap(), "");
            assert_eq!(cursor.string().unwrap(), "Open file");
            // The array length excludes the padding before its first entry,
            // so walking it must end exactly at the array end.
            let dict_len = cursor.u32().unwrap() as usize;
            cursor.align(8).unwrap();
            let end = cursor.pos + dict_len;
            let mut keys = Vec::new();
            while cursor.pos < end {
                cursor.align(8).unwrap();
                let key = cursor.string().unwrap().to_owned();
                let sig = cursor.signature().unwrap().to_owned();
                skip_value(&mut cursor, &sig).unwrap();
                keys.push((key, sig));
            }
            assert_eq!(cursor.pos, end);
            assert_eq!(
                keys,
                [
                    ("handle_token".to_owned(), "s".to_owned()),
                    ("modal".to_owned(), "b".to_owned()),
                    ("current_folder".to_owned(), "ay".to_owned()),
                    ("filters".to_owned(), "a(sa(us))".to_owned()),
                ]
            );
            // A save dialog asks for a name: no filters, no start folder.
            let mut save = Writer::default();
            options(&mut save, Kind::Save, None, "token_2");
            let mut cursor = Cursor::new(&save.buf, true);
            let dict_len = cursor.u32().unwrap() as usize;
            cursor.align(8).unwrap();
            let end = cursor.pos + dict_len;
            let mut keys = Vec::new();
            while cursor.pos < end {
                cursor.align(8).unwrap();
                let key = cursor.string().unwrap().to_owned();
                let sig = cursor.signature().unwrap().to_owned();
                skip_value(&mut cursor, &sig).unwrap();
                keys.push(key);
            }
            assert_eq!(keys, ["handle_token", "modal"]);
        }

        /// The body of a Request.Response signal: (code, {'uris': uris}).
        fn response_body(code: u32, uris: &[&str]) -> Vec<u8> {
            let mut writer = Writer::default();
            writer.u32(code);
            let (dict_at, dict_begin) = writer.array_begin(8);
            writer.align(8);
            writer.string("uris");
            writer.signature("as");
            let (uris_at, uris_begin) = writer.array_begin(4);
            for uri in uris {
                writer.string(uri);
            }
            writer.array_end(uris_at, uris_begin);
            writer.array_end(dict_at, dict_begin);
            writer.buf
        }

        // ---------------------------------------------------------- private bus

        struct Bus {
            child: Child,
            address: String,
        }

        impl Drop for Bus {
            fn drop(&mut self) {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }

        fn private_bus() -> Option<Bus> {
            use std::io::BufRead;
            let mut child = Command::new("dbus-daemon")
                .args(["--session", "--print-address=1", "--nofork"])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .ok()?;
            let stdout = child.stdout.take()?;
            let mut line = String::new();
            std::io::BufReader::new(stdout).read_line(&mut line).ok()?;
            let address = line.trim().to_owned();
            if address.is_empty() {
                return None;
            }
            Some(Bus { child, address })
        }

        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Behaviour {
            Cancel,
            WaitForClose,
            DieAfterOpen,
        }

        struct MockPortal {
            stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
            log: std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>,
            thread: Option<std::thread::JoinHandle<()>>,
        }

        impl Drop for MockPortal {
            fn drop(&mut self) {
                self.stop
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                if let Some(thread) = self.thread.take() {
                    let _ = thread.join();
                }
            }
        }

        const REQUEST: &str = "/org/freedesktop/portal/desktop/request/1_1/rosm_test";

        fn spawn_portal(
            bus: &Bus,
            behaviour: Behaviour,
        ) -> (MockPortal, std::sync::mpsc::Receiver<()>) {
            use std::sync::atomic::{AtomicBool, Ordering};
            use std::sync::{mpsc, Arc, Mutex};
            let address = bus.address.clone();
            let stop = Arc::new(AtomicBool::new(false));
            let thread_stop = stop.clone();
            let log = Arc::new(Mutex::new(Vec::new()));
            let thread_log = log.clone();
            let (ready_tx, ready_rx) = mpsc::channel();
            let thread = std::thread::spawn(move || {
                let address = parse_address(&address).expect("bus address");
                let mut connection = Connection::connect(&address).expect("portal connection");
                let mut body = Writer::default();
                body.string(PORTAL_DEST);
                body.u32(0);
                connection
                    .call(
                        "org.freedesktop.DBus",
                        "/org/freedesktop/DBus",
                        "org.freedesktop.DBus",
                        "RequestName",
                        "su",
                        &body.buf,
                        Duration::from_secs(2),
                    )
                    .expect("RequestName");
                let _ = ready_tx.send(());
                while !thread_stop.load(Ordering::SeqCst) {
                    let deadline = Instant::now() + Duration::from_millis(200);
                    let Ok(message) = connection.read_message(deadline) else {
                        continue;
                    };
                    match (message.interface.as_deref(), message.member.as_deref()) {
                        (Some("org.freedesktop.portal.FileChooser"), Some("OpenFile" | "SaveFile")) => {
                            thread_log.lock().unwrap().push("OpenFile");
                            let mut reply = Writer::default();
                            reply.string(REQUEST);
                            connection
                                .send_reply(&message, "o", &reply.buf)
                                .expect("open reply");
                            match behaviour {
                                Behaviour::Cancel => {
                                    let body = response_body(1, &[]);
                                    connection
                                        .send_signal(
                                            REQUEST,
                                            REQUEST_INTERFACE,
                                            "Response",
                                            "ua{sv}",
                                            &body,
                                        )
                                        .expect("cancel signal");
                                }
                                Behaviour::WaitForClose | Behaviour::DieAfterOpen => {
                                    if behaviour == Behaviour::DieAfterOpen {
                                        break;
                                    }
                                }
                            }
                        }
                        (Some(REQUEST_INTERFACE), Some("Close")) => {
                            thread_log.lock().unwrap().push("Close");
                            let body = response_body(1, &[]);
                            connection
                                .send_signal(
                                    REQUEST,
                                    REQUEST_INTERFACE,
                                    "Response",
                                    "ua{sv}",
                                    &body,
                                )
                                .expect("close signal");
                        }
                        (Some("org.freedesktop.DBus"), Some(_)) => {
                            connection
                                .send_reply(&message, "", &[])
                                .expect("daemon reply");
                        }
                        _ => {
                            connection
                                .send_reply(&message, "", &[])
                                .expect("generic reply");
                        }
                    }
                }
            });
            (
                MockPortal {
                    stop,
                    log,
                    thread: Some(thread),
                },
                ready_rx,
            )
        }

        /// Children of the calling thread: a parallel test harness runs each
        /// test on its own thread, so this ignores the other tests' helpers.
        fn child_count() -> usize {
            std::fs::read_to_string("/proc/thread-self/children")
                .map(|text| text.split_whitespace().count())
                .unwrap_or(0)
        }

        #[test]
        fn a_cancelled_portal_response_ends_the_wait() {
            let Some(bus) = private_bus() else {
                eprintln!("dbus-daemon is not available; skipping");
                return;
            };
            let (portal, ready) = spawn_portal(&bus, Behaviour::Cancel);
            ready.recv_timeout(Duration::from_secs(2)).expect("portal ready");
            let before = child_count();
            let mut session = Session::connect_to(&bus.address).expect("app connection");
            let started = Instant::now();
            let (response, shown) =
                session.choose(Kind::Open, None, "test", Duration::from_secs(30));
            let elapsed = started.elapsed();
            assert!(shown, "the request handle was returned");
            assert_eq!(response.map(|response| response.code), Some(1));
            assert!(elapsed < Duration::from_secs(2), "elapsed {elapsed:?}");
            assert_eq!(child_count(), before, "the portal path starts no processes");
            assert!(portal.log.lock().unwrap().contains(&"OpenFile"));
        }

        #[test]
        fn a_timeout_closes_the_request_and_returns() {
            let Some(bus) = private_bus() else {
                return;
            };
            let (portal, ready) = spawn_portal(&bus, Behaviour::WaitForClose);
            ready.recv_timeout(Duration::from_secs(2)).expect("portal ready");
            let mut session = Session::connect_to(&bus.address).expect("app connection");
            let started = Instant::now();
            let (response, shown) =
                session.choose(Kind::Save, None, "test", Duration::from_millis(300));
            let elapsed = started.elapsed();
            assert!(shown);
            assert_eq!(response, None, "no Response before the timeout");
            assert!(elapsed >= Duration::from_millis(300), "elapsed {elapsed:?}");
            assert!(elapsed < Duration::from_secs(3), "elapsed {elapsed:?}");
            // The close call was sent and its Response consumed.
            let deadline = Instant::now() + Duration::from_secs(2);
            while !portal.log.lock().unwrap().contains(&"Close")
                && Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(portal.log.lock().unwrap().contains(&"Close"));
        }

        #[test]
        fn a_vanishing_portal_ends_the_wait() {
            let Some(bus) = private_bus() else {
                return;
            };
            let (_portal, ready) = spawn_portal(&bus, Behaviour::DieAfterOpen);
            ready.recv_timeout(Duration::from_secs(2)).expect("portal ready");
            let mut session = Session::connect_to(&bus.address).expect("app connection");
            let started = Instant::now();
            let (response, shown) =
                session.choose(Kind::Open, None, "test", Duration::from_secs(30));
            assert!(shown);
            assert_eq!(response, None);
            assert!(started.elapsed() < Duration::from_secs(3));
        }

        #[test]
        fn repeated_open_cancel_cycles_all_return() {
            let Some(bus) = private_bus() else {
                return;
            };
            let (_portal, ready) = spawn_portal(&bus, Behaviour::Cancel);
            ready.recv_timeout(Duration::from_secs(2)).expect("portal ready");
            let mut session = Session::connect_to(&bus.address).expect("app connection");
            for cycle in 0..3 {
                let (response, shown) =
                    session.choose(Kind::Open, None, "test", Duration::from_secs(5));
                assert!(shown, "cycle {cycle}");
                assert_eq!(response.map(|response| response.code), Some(1), "cycle {cycle}");
            }
        }
    }
}
