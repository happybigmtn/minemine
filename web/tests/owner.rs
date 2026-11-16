//! What a page does for an owner (`docs/build/WALLET.md`): the secret phrase and its key, a
//! passkey's key from what a browser gives, the candidates an assertion could be a passkey's,
//! and the transactions an owner's proof makes. The phrase's vectors in
//! `tests/vectors/phrase.json` are checked again by `client/test/wallet-vectors.test.ts`.
use mine_core::{hex, parse_hex, Json};
use mine_node::{
    local::Local,
    types::Tx,
    wallet::{self, soft::Passkey, WalletRules},
};
use mine_web::{
    page::{owner, Page, PasskeyAssertion},
    phrase,
    session::public_of,
};

fn local() -> Local {
    Local {
        validators: 4,
        players: 4,
        base_port: 0,
        start_ms: 1_800_000_000_000,
        tick_ms: 60_000,
        delay_steps: 300,
        ceremony_blocks: 30,
        takeover_blocks: 10,
        hosts: Vec::new(),
        house_min: false,
        window_ms: None,
    }
}

const ENTROPIES: [[u8; 16]; 3] = [
    [0; 16],
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [0xff; 16],
];

#[test]
fn twelve_words_are_bip39s_and_the_key_is_this_chains() {
    // BIP-39's own test vectors for these three.
    let known = [
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
        "abandon amount liar amount expire adjust cage candy arch gather drum buyer",
        "zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo wrong",
    ];
    let mut vectors = Vec::new();
    for (entropy, words) in ENTROPIES.iter().zip(known) {
        assert_eq!(phrase::words(entropy), words);
        assert_eq!(phrase::entropy(words), Ok(*entropy));
        // Case and spacing are not part of the phrase.
        let untidy = format!("  {}  ", words.to_uppercase().replace(' ', "   "));
        assert_eq!(phrase::key(&untidy), phrase::key(words));
        let seed = phrase::seed(entropy);
        let mut framed = vec![15u8];
        framed.extend_from_slice(b"DRAUPNIR_PHRASE");
        framed.extend_from_slice(entropy);
        assert_eq!(hex(&seed), owner::phrase_key(words).unwrap());
        let public = public_of(&seed).unwrap();
        vectors.push(Json::obj([
            ("entropy", Json::from(hex(entropy))),
            ("words", Json::from(words)),
            ("framed", Json::from(hex(&framed))),
            ("seed", Json::from(hex(&seed))),
            ("key", Json::from(hex(&public))),
        ]));
    }
    // Refused: a word changed (the checksum), a word not in the list, eleven words, thirteen.
    let bad = [
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon",
        "zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo",
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abuot",
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
    ];
    for words in bad {
        assert!(phrase::key(words).is_err(), "{words}");
    }
    let made = Json::obj([
        ("vectors", Json::Arr(vectors)),
        (
            "refused",
            Json::Arr(bad.iter().map(|w| Json::from(*w)).collect()),
        ),
    ])
    .canonical();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/vectors/phrase.json");
    if std::env::var("WRITE_VECTORS").is_ok() {
        std::fs::write(&path, format!("{made}\n")).unwrap();
    }
    let kept = std::fs::read_to_string(&path).expect("tests/vectors/phrase.json");
    assert_eq!(
        kept.trim_end(),
        made,
        "run with WRITE_VECTORS=1 to write them again"
    );
    // Every 16 bytes round-trip.
    let mut e = [7u8; 16];
    for i in 0..500u32 {
        e[(i % 16) as usize] = e[(i % 16) as usize].wrapping_mul(31).wrapping_add(i as u8);
        assert_eq!(phrase::entropy(&phrase::words(&e)), Ok(e));
    }
}

#[test]
fn a_passkeys_key_is_read_from_what_a_browser_gives() {
    let passkey = Passkey::new(&[41; 32]).unwrap();
    let pk = passkey.public();
    // The uncompressed point, as SubjectPublicKeyInfo and as a COSE key inside other bytes.
    let point = {
        use mine_node::wallet::passkey_key;
        let key = passkey_key(&pk).unwrap();
        key.to_sec1_point(false).as_bytes().to_vec()
    };
    let mut spki = parse_hex("0x3059301306072a8648ce3d020106082a8648ce3d030107034200").unwrap();
    spki.extend_from_slice(&point);
    assert_eq!(owner::passkey_key(&hex(&spki)), Ok(hex(&pk)));
    let mut attestation = vec![0xa3, 0x63, 0x66, 0x6d, 0x74, 0x64, 0x6e, 0x6f, 0x6e, 0x65];
    attestation.extend_from_slice(&[9; 80]);
    attestation.extend_from_slice(&[0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20]);
    attestation.extend_from_slice(&point[1..33]);
    attestation.extend_from_slice(&[0x22, 0x58, 0x20]);
    attestation.extend_from_slice(&point[33..]);
    assert_eq!(owner::passkey_key(&hex(&attestation)), Ok(hex(&pk)));
    // Neither, or a point off the curve.
    assert!(owner::passkey_key(&hex(&[1, 2, 3])).is_err());
    let mut off = spki.clone();
    off[40] ^= 1;
    assert!(owner::passkey_key(&hex(&off)).is_err());
    assert_eq!(
        owner::passkey_account(&hex(&pk)),
        Ok(hex(&wallet::passkey_account(&pk)))
    );
}

#[test]
fn a_page_with_nothing_stored_finds_the_passkey_from_its_signature() {
    let passkey = Passkey::new(&[42; 32]).unwrap();
    for n in 0..20u8 {
        let assertion = passkey.assert("prrp.fun", "https://prrp.fun", &[n; 32]);
        let signature: [u8; 64] = assertion.signature.clone().try_into().unwrap();
        let found = wallet::recover(&assertion.auth_data, &assertion.client_data, &signature);
        assert!(found.contains(&passkey.public()) && found.len() <= 2);
    }
    // Two assertions' candidates have exactly the passkey in common.
    let a = passkey.assert("prrp.fun", "https://prrp.fun", &[1; 32]);
    let b = passkey.assert("prrp.fun", "https://prrp.fun", &[2; 32]);
    let of = |x: &wallet::soft::Assertion| {
        wallet::recover(
            &x.auth_data,
            &x.client_data,
            &x.signature.clone().try_into().unwrap(),
        )
    };
    let both: Vec<_> = of(&a).into_iter().filter(|k| of(&b).contains(k)).collect();
    assert_eq!(both, vec![passkey.public()]);
}

#[test]
fn a_session_with_no_key_of_the_account_has_owners_sign_outside_it() {
    let local = local();
    let chain = local.chain();
    let anchor = hex(&mine_light::light::Light::anchor_of(&local.genesis())
        .unwrap()
        .encode());
    let passkey = Passkey::new(&[43; 32]).unwrap();
    let pk = passkey.public();
    let account = wallet::passkey_account(&pk);
    let session_secret = [44u8; 32];
    let session_public = public_of(&session_secret).unwrap();
    let page = Page::for_account(&anchor, &hex(&account), &hex(&session_secret)).unwrap();
    assert!(page.detached());
    assert_eq!(page.address(), hex(&account));
    assert_eq!(page.session_key(), hex(&session_public));
    // The account itself is not a session key of itself.
    assert!(Page::for_account(&anchor, &hex(&session_public), &hex(&session_secret)).is_err());

    // The passkey authorises the session key: the page asks for the challenge, the browser
    // returns an assertion with a DER signature, and the page makes the transaction of it.
    let call = owner::authorise(&hex(&session_public), 15, "100", "2", 500).unwrap();
    let message = Json::parse(&page.owner_message(&call, 0).unwrap()).unwrap();
    let challenge: [u8; 32] = parse_hex(message.get("challenge").unwrap().as_str().unwrap())
        .unwrap()
        .try_into()
        .unwrap();
    let assertion = passkey.assert("prrp.fun", "https://prrp.fun", &challenge);
    let der = der_of(&assertion.signature, true);
    let signed = page
        .owner_tx_passkey(
            &call,
            0,
            &hex(&pk),
            &hex(&assertion.auth_data),
            &hex(&assertion.client_data),
            &hex(&der),
        )
        .unwrap();
    let signed = Json::parse(&signed).unwrap();
    assert_eq!(signed.get("kind").and_then(Json::as_str), Some("authorise"));
    let tx = Tx::decode(&parse_hex(signed.get("tx").unwrap().as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(
        tx.check(&chain.config.chain_id, &WalletRules::settled()),
        Ok(())
    );
    assert_eq!(tx.signer, account);

    // The passkey signs the last height as part of the challenge, not just the call and nonce.
    let until = 123;
    let message = Json::parse(&page.owner_message_until(&call, 0, Some(until)).unwrap()).unwrap();
    let challenge: [u8; 32] = parse_hex(message.get("challenge").unwrap().as_str().unwrap())
        .unwrap()
        .try_into()
        .unwrap();
    let assertion = passkey.assert("prrp.fun", "https://prrp.fun", &challenge);
    let signed = page
        .owner_tx_passkey_until(
            &call,
            0,
            &hex(&pk),
            PasskeyAssertion {
                auth_data: &hex(&assertion.auth_data),
                client_data: &hex(&assertion.client_data),
                signature: &hex(&der_of(&assertion.signature, false)),
            },
            Some(until),
        )
        .unwrap();
    let signed = Json::parse(&signed).unwrap();
    let mut bounded =
        Tx::decode(&parse_hex(signed.get("tx").unwrap().as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(bounded.until, Some(until));
    assert!(bounded.verify(&chain.config.chain_id, &WalletRules::settled()));
    bounded.until = Some(until + 1);
    assert!(!bounded.verify(&chain.config.chain_id, &WalletRules::settled()));

    // A secret phrase's key signs as an owner of the same account, under the owner's namespace.
    let words = phrase::words(&[5; 16]);
    let secret = owner::phrase_key(&words).unwrap();
    // The call that adds an owner carries that owner's own agreement: a plain key's signature,
    // or a passkey's assertion over the account's challenge.
    let add = page.add_owner_by_key(&secret, 900).unwrap();
    let challenge: [u8; 32] = parse_hex(&page.accept_challenge(900))
        .unwrap()
        .try_into()
        .unwrap();
    let agreed = passkey.assert("prrp.fun", "https://prrp.fun", &challenge);
    let by_passkey = page
        .add_owner_passkey(
            &hex(&pk),
            900,
            &hex(&agreed.auth_data),
            &hex(&agreed.client_data),
            &hex(&der_of(&agreed.signature, false)),
        )
        .unwrap();
    for call in [&add, &by_passkey] {
        let signed = Json::parse(&page.owner_tx_key(call, 1, &secret).unwrap()).unwrap();
        let tx = Tx::decode(&parse_hex(signed.get("tx").unwrap().as_str().unwrap()).unwrap());
        assert_eq!(
            tx.unwrap()
                .check(&chain.config.chain_id, &WalletRules::settled()),
            Ok(())
        );
    }
    let signed = Json::parse(&page.owner_tx_key(&add, 1, &secret).unwrap()).unwrap();
    assert_eq!(signed.get("kind").and_then(Json::as_str), Some("owner"));
    let tx = Tx::decode(&parse_hex(signed.get("tx").unwrap().as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(
        tx.check(&chain.config.chain_id, &WalletRules::settled()),
        Ok(())
    );
    let (by, home) = tx.proved().unwrap();
    assert_eq!(
        (by, home.0),
        (
            mine_kernel::Owner::Key(public_of(&parse_hex(&secret).unwrap()).unwrap()),
            public_of(&parse_hex(&secret).unwrap()).unwrap()
        )
    );
}

/// `r ‖ s` as ASN.1 DER, with `s` put in the upper half if asked: what an authenticator may give.
fn der_of(signature: &[u8], high: bool) -> Vec<u8> {
    const ORDER: [u8; 32] = [
        0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xbc, 0xe6, 0xfa, 0xad, 0xa7, 0x17, 0x9e, 0x84, 0xf3, 0xb9, 0xca, 0xc2, 0xfc, 0x63,
        0x25, 0x51,
    ];
    let mut s = signature[32..].to_vec();
    if high {
        let mut borrow = 0i16;
        for i in (0..32).rev() {
            let d = i16::from(ORDER[i]) - i16::from(signature[32 + i]) - borrow;
            borrow = i16::from(d < 0);
            s[i] = (d + 256 * borrow) as u8;
        }
    }
    let int = |bytes: &[u8]| {
        let mut v: Vec<u8> = bytes.iter().copied().skip_while(|b| *b == 0).collect();
        if v.first().is_none_or(|b| b & 0x80 != 0) {
            v.insert(0, 0);
        }
        let mut out = vec![2, v.len() as u8];
        out.extend(v);
        out
    };
    let body = [int(&signature[..32]), int(&s)].concat();
    let mut out = vec![0x30, body.len() as u8];
    out.extend(body);
    out
}
