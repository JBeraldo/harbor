pub mod capabilities;
pub mod connection;
pub mod database;
mod diagnostics;
mod driver;
pub mod error;
pub mod explorer;
pub mod profiles;
pub mod query;
pub mod schema;
pub mod session;
pub mod sql;
pub mod storage;
pub mod table;
pub mod transfer;

#[cfg(test)]
mod test_support;

fn digest_hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut text, "{byte:02x}").unwrap();
    }
    text
}
