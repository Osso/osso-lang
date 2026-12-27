//! `std::hash`: hash functions for whole `bytes`, and for data that comes in pieces.

use crate::code::panic;
use crate::native::{Native, bytes, count_of, native};
use crate::operations::type_named;
use crate::system::from_bytes;
use crate::task::shared;
use crate::value::{Data, Shared, TypeId, Value};
use md5::Md5;
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha384, Sha512};
use std::any::Any;
use std::sync::Arc;

/// What `Hasher` of `std` holds. An update makes a new one, because a copy of it in the program must
/// keep its state.
#[derive(Clone)]
enum Hasher {
    Md5(Md5),
    Sha1(Sha1),
    Sha256(Sha256),
    Sha384(Sha384),
    Sha512(Sha512),
}

impl Hasher {
    fn into_value(self) -> Value {
        Value::object(Data::Shared(Arc::new(self)))
    }

    fn updated(&self, data: &[u8]) -> Self {
        match self.clone() {
            Self::Md5(state) => Self::Md5(state.chain_update(data)),
            Self::Sha1(state) => Self::Sha1(state.chain_update(data)),
            Self::Sha256(state) => Self::Sha256(state.chain_update(data)),
            Self::Sha384(state) => Self::Sha384(state.chain_update(data)),
            Self::Sha512(state) => Self::Sha512(state.chain_update(data)),
        }
    }

    fn finish(self) -> Vec<u8> {
        match self {
            Self::Md5(state) => state.finalize().to_vec(),
            Self::Sha1(state) => state.finalize().to_vec(),
            Self::Sha256(state) => state.finalize().to_vec(),
            Self::Sha384(state) => state.finalize().to_vec(),
            Self::Sha512(state) => state.finalize().to_vec(),
        }
    }
}

impl Shared for Hasher {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn name(&self) -> &'static str {
        "hasher"
    }

    fn type_id(&self) -> TypeId {
        type_named("std::hash", "Hasher")
    }
}

pub fn find(name: &str) -> Option<Native> {
    fn digest<D: Digest>(data: &Value) -> Value {
        from_bytes(D::digest(bytes(data)).to_vec())
    }
    Some(match name {
        "crc32" => native!(|a| {
            let mut sum = flate2::Crc::new();
            sum.update(bytes(&a.value(0)));
            Value::int(sum.sum().into())
        }),
        "Hasher::md5" => native!(|_| Hasher::Md5(Md5::new()).into_value()),
        "Hasher::sha1" => native!(|_| Hasher::Sha1(Sha1::new()).into_value()),
        "Hasher::sha256" => native!(|_| Hasher::Sha256(Sha256::new()).into_value()),
        "Hasher::sha384" => native!(|_| Hasher::Sha384(Sha384::new()).into_value()),
        "Hasher::sha512" => native!(|_| Hasher::Sha512(Sha512::new()).into_value()),
        "Hasher::update" => native!(|a| {
            let data = a.value(1);
            let place = a.place(0);
            *place = shared::<Hasher>(place).updated(bytes(&data)).into_value();
            Value::UNIT
        }),
        "Hasher::finish" => {
            native!(|a| from_bytes(shared::<Hasher>(&a.value(0)).clone().finish()))
        }
        "md5" => native!(|a| digest::<Md5>(&a.value(0))),
        "sha1" => native!(|a| digest::<Sha1>(&a.value(0))),
        "sha256" => native!(|a| digest::<Sha256>(&a.value(0))),
        "hmac_sha256" => native!(|a| {
            from_bytes(HmacSha256::new(bytes(&a.value(0))).sign(bytes(&a.value(1))).to_vec())
        }),
        "pbkdf2_sha256" => native!(|a| {
            let (password, salt, rounds) = (a.value(0), a.value(1), count_of(&a.value(2)));
            if rounds == 0 {
                panic("`rounds` must be at least 1");
            }
            from_bytes(pbkdf2_sha256(bytes(&password), bytes(&salt), rounds).to_vec())
        }),
        "sha384" => native!(|a| digest::<Sha384>(&a.value(0))),
        "sha512" => native!(|a| digest::<Sha512>(&a.value(0))),
        _ => return None,
    })
}

/// RFC 2104. It has read the key already, so each message costs only its own blocks.
struct HmacSha256 {
    inner: Sha256,
    outer: Sha256,
}

impl HmacSha256 {
    fn new(key: &[u8]) -> Self {
        let mut block = [0; 64];
        if key.len() > block.len() {
            block[..32].copy_from_slice(&Sha256::digest(key));
        } else {
            block[..key.len()].copy_from_slice(key);
        }
        let start = |mask: u8| Sha256::new().chain_update(block.map(|byte| byte ^ mask));
        Self { inner: start(0x36), outer: start(0x5c) }
    }

    fn sign(&self, data: &[u8]) -> [u8; 32] {
        let inner = self.inner.clone().chain_update(data).finalize();
        self.outer.clone().chain_update(inner).finalize().into()
    }
}

/// The first block of RFC 8018, which has 32 bytes.
fn pbkdf2_sha256(password: &[u8], salt: &[u8], rounds: usize) -> [u8; 32] {
    let mac = HmacSha256::new(password);
    let mut block = mac.sign(&[salt, &[0, 0, 0, 1]].concat());
    let mut key = block;
    for _ in 1..rounds {
        block = mac.sign(&block);
        for (byte, other) in key.iter_mut().zip(block) {
            *byte ^= other;
        }
    }
    key
}
