//! Where Snowflake is, and who is asking.
//!
//! Either with a programmatic access token, or with a token made here and signed
//! with the user's private key, as in
//! <https://docs.snowflake.com/en/developer-guide/sql-api/authenticating>.

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use plugin_kit::serde_json::json;
use plugin_kit::{Error, Result, Settings};
use ring::rand::SystemRandom;
use ring::signature::{KeyPair, RSA_PKCS1_SHA256, RsaKeyPair};
use std::time::{SystemTime, UNIX_EPOCH};

/// Snowflake takes one for an hour at most.
const LASTS: u64 = 55 * 60;

#[derive(Debug, PartialEq)]
pub struct Place {
    /// With `https://` before it.
    pub address: String,
    /// As it is written in a token.
    account: String,
}

/// From whatever people have at hand: the account, or an address with it. A login is
/// sent there, so it is never anywhere but at Snowflake.
pub fn place(given: &str) -> Result<Place> {
    let odd = || {
        Error::new(format!(
            "'{given}' is not a Snowflake account. It looks like myorg-myaccount. In Snowflake, \
             open the menu of your account at the bottom left to copy it."
        ))
    };
    let given = given.trim();
    // Only for trying it out, on this computer.
    if let Some(port) = given.strip_prefix("http://127.0.0.1:") {
        port.parse::<u16>().map_err(|_| odd())?;
        let (address, account) = (given.to_string(), "HERE".to_string());
        return Ok(Place { address, account });
    }
    let bare = given.strip_prefix("https://").unwrap_or(given);
    let mut parts = bare.split('/');
    let first = parts.next().unwrap_or_default();
    let name = if first.eq_ignore_ascii_case("app.snowflake.com") {
        let (org, account) = (parts.next(), parts.next());
        let (Some(org), Some(account)) = (org, account) else {
            return Err(odd());
        };
        format!("{org}-{account}")
    } else {
        first.to_string()
    };
    let lower = name.to_ascii_lowercase();
    let ends = [".snowflakecomputing.com", ".snowflakecomputing.cn"];
    let end = ends.iter().find(|end| lower.ends_with(*end));
    // An address is that of Snowflake, or it is somewhere else.
    if end.is_none() && first == name && bare != given {
        return Err(odd());
    }
    let name = &name[..name.len() - end.map_or(0, |end| end.len())];
    let fine = |part: &str| {
        let known = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
        !part.is_empty() && part.bytes().all(known)
    };
    if !name.split('.').all(fine) {
        return Err(odd());
    }
    // An underscore cannot be in the name of a server.
    let host = name.to_ascii_lowercase().replace('_', "-");
    let account = name.split('.').next().unwrap_or_default();
    Ok(Place {
        address: format!("https://{host}{}", end.unwrap_or(&ends[0])),
        account: account.to_ascii_uppercase(),
    })
}

/// A token, and what kind it is.
pub struct Login {
    pub token: String,
    pub kind: &'static str,
}

pub fn login(settings: &Settings, place: &Place) -> Result<Login> {
    if settings.get("login") != Some("key") {
        let token = settings.get("token").map(str::trim);
        let token = token.ok_or_else(|| Error::login("Fill in the access token."))?;
        // It goes into a line of its own.
        if !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Error::login("This is not an access token. Copy it again."));
        }
        return Ok(Login {
            token: token.into(),
            kind: "PROGRAMMATIC_ACCESS_TOKEN",
        });
    }
    let missing = |what: &str| Error::login(format!("Fill in {what} to log in with a key."));
    let user = settings
        .get("user")
        .ok_or_else(|| missing("the username"))?;
    let path = settings.get("key_file");
    let path = path.ok_or_else(|| missing("the file of the private key"))?;
    let text = std::fs::read_to_string(path)
        .map_err(|e| Error::new(format!("The private key {path} could not be read: {e}.")))?;
    let key = key(&text, settings.get("key_password"))?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_err(|_| Error::new("The clock of this computer is not set."))?;
    Ok(Login {
        token: signed(&key, &place.account, user, now.as_secs())?,
        kind: "KEYPAIR_JWT",
    })
}

/// A private key from a PEM file, in any of the forms that openssl writes.
fn key(text: &str, password: Option<&str>) -> Result<RsaKeyPair> {
    let odd = || {
        Error::new(
            "The file is not a private RSA key. It has to begin with BEGIN PRIVATE KEY, \
             BEGIN ENCRYPTED PRIVATE KEY or BEGIN RSA PRIVATE KEY.",
        )
    };
    let begin = text.find("-----BEGIN ").ok_or_else(odd)?;
    let (kind, rest) = text[begin + 11..].split_once("-----").ok_or_else(odd)?;
    let (body, _) = rest.split_once("-----END").ok_or_else(odd)?;
    let body: String = body.split_whitespace().collect();
    let bytes = STANDARD.decode(body).map_err(|_| odd())?;
    let refused = |e: ring::error::KeyRejected| {
        Error::new(format!(
            "The private key cannot be used: {e}. It has to be an RSA key of 2048 bits or more."
        ))
    };
    match kind {
        "PRIVATE KEY" => RsaKeyPair::from_pkcs8(&bytes).map_err(refused),
        "RSA PRIVATE KEY" => RsaKeyPair::from_der(&bytes).map_err(refused),
        "ENCRYPTED PRIVATE KEY" => {
            let password = password
                .ok_or_else(|| Error::login("The private key has a password. Fill it in."))?;
            let locked = pkcs8::EncryptedPrivateKeyInfo::try_from(&*bytes).map_err(|_| odd())?;
            let open = locked.decrypt(password).map_err(|_| {
                Error::login(
                    "The private key could not be opened. Check its password. If that is right, \
                     make the key again with -v2 aes-256-cbc.",
                )
            })?;
            RsaKeyPair::from_pkcs8(open.as_bytes()).map_err(refused)
        }
        _ => Err(odd()),
    }
}

/// How Snowflake knows a public key: by the SHA-256 of it with what kind it is.
fn fingerprint(key: &RsaKeyPair) -> String {
    fn part(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
        let inside = parts.concat();
        let mut out = vec![tag];
        match inside.len() {
            n @ 0..128 => out.push(n as u8),
            n => {
                let long = n.to_be_bytes();
                let long = &long[long.iter().take_while(|b| **b == 0).count()..];
                out.push(0x80 | long.len() as u8);
                out.extend(long);
            }
        }
        out.extend(inside);
        out
    }
    // The name of RSA in DER: 1.2.840.113549.1.1.1, and that there is no more to it.
    const RSA: [u8; 13] = [
        0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00,
    ];
    let bits = part(0x03, &[&[0], key.public_key().as_ref()]);
    let whole = part(0x30, &[&part(0x30, &[&RSA]), &bits]);
    let sum = ring::digest::digest(&ring::digest::SHA256, &whole);
    format!("SHA256:{}", STANDARD.encode(sum))
}

fn signed(key: &RsaKeyPair, account: &str, user: &str, now: u64) -> Result<String> {
    let who = format!("{account}.{}", crate::sql::stored(user));
    let head = json!({ "alg": "RS256", "typ": "JWT" });
    let body = json!({
        "iss": format!("{who}.{}", fingerprint(key)),
        "sub": who,
        "iat": now,
        "exp": now + LASTS,
    });
    let part = |json: plugin_kit::serde_json::Value| URL_SAFE_NO_PAD.encode(json.to_string());
    let text = format!("{}.{}", part(head), part(body));
    let mut signature = vec![0; key.public().modulus_len()];
    key.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        text.as_bytes(),
        &mut signature,
    )
    .map_err(|_| Error::new("The private key could not sign."))?;
    Ok(format!("{text}.{}", URL_SAFE_NO_PAD.encode(signature)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey};

    /// Made for this with openssl, and used nowhere.
    const PLAIN: &str = include_str!("../tests/key.p8");
    const LOCKED: &str = include_str!("../tests/key_locked.p8");
    const OLD: &str = include_str!("../tests/key_old.pem");
    /// By `openssl rsa -pubout -outform DER | openssl dgst -sha256 -binary | base64`.
    const PRINT: &str = include_str!("../tests/key.fingerprint");

    #[test]
    fn an_account_is_known_however_it_is_given() {
        let at = |given: &str| place(given).map(|p| (p.address, p.account));
        let usual = (
            "https://myorg-my-account.snowflakecomputing.com".to_string(),
            "MYORG-MY_ACCOUNT".to_string(),
        );
        for given in [
            "myorg-my_account",
            " MyOrg-My_Account ",
            "https://app.snowflake.com/myorg/my_account/#/homepage",
            "https://myorg-my_account.snowflakecomputing.com/console",
        ] {
            assert_eq!(at(given).unwrap(), usual, "{given}");
        }
        let (address, account) = at("ab12345.eu-central-1.aws").unwrap();
        assert_eq!(
            address,
            "https://ab12345.eu-central-1.aws.snowflakecomputing.com"
        );
        assert_eq!(account, "AB12345");
    }

    #[test]
    fn a_login_goes_nowhere_else() {
        for given in [
            "",
            "https://example.com/",
            "a@example.com",
            "x.snowflakecomputing.com.example.com:443",
            "x.snowflakecomputing.com@example.com",
            "http://127.0.0.1:80@example.com",
            "http://myorg-a.snowflakecomputing.com",
            "x?.snowflakecomputing.com",
            "https://app.snowflake.com/myorg",
            "https://example.com",
            "https://app.snowflake.com.example.com/myorg/a",
        ] {
            match place(given) {
                Err(_) => {}
                // A host of that name at Snowflake can only be an account.
                Ok(p) => assert!(
                    p.address.ends_with(".snowflakecomputing.com")
                        && !p.address[8..].contains(['/', '@', ':', '?']),
                    "{given}: {p:?}"
                ),
            }
        }
    }

    #[test]
    fn a_key_signs_for_the_user_it_belongs_to() {
        let plain = key(PLAIN, None).unwrap();
        assert_eq!(fingerprint(&plain), format!("SHA256:{}", PRINT.trim()));
        for other in [key(LOCKED, Some("test")), key(OLD, None)] {
            assert_eq!(fingerprint(&other.unwrap()), fingerprint(&plain));
        }
        let token = signed(&plain, "MYORG-A", "ann", 1_000).unwrap();
        let (text, signature) = token.rsplit_once('.').unwrap();
        let signature = URL_SAFE_NO_PAD.decode(signature).unwrap();
        let public = plain.public_key().as_ref();
        UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, public)
            .verify(text.as_bytes(), &signature)
            .unwrap();
        let body = URL_SAFE_NO_PAD
            .decode(text.split_once('.').unwrap().1)
            .unwrap();
        let body: plugin_kit::serde_json::Value =
            plugin_kit::serde_json::from_slice(&body).unwrap();
        assert_eq!(body["sub"], "MYORG-A.ANN");
        assert_eq!(body["iss"], format!("MYORG-A.ANN.SHA256:{}", PRINT.trim()));
        assert_eq!(body["exp"], 1_000 + 55 * 60);
    }

    #[test]
    fn a_key_that_cannot_be_used_says_why() {
        let why = |text, password| key(text, password).unwrap_err().to_string();
        assert!(why(LOCKED, None).contains("has a password"));
        assert!(why(LOCKED, Some("no")).contains("Check its password"));
        assert!(why("-----BEGIN PUBLIC KEY-----\nAAAA\n-----END", None).contains("not a private"));
        assert!(why("hello", None).contains("not a private"));
    }
}
