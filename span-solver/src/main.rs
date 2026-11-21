//! `span-solve`: the exact basic-strategy solver for Span, the Adit's Blackjack.
//!
//! - `span-solve part --ups 2,3 [--decks 8] --out FILE`: works the named up cards out (each on its
//!   own thread) and writes one line per up card: its residues, its floating-point shadow, the
//!   deepest path and how long it took. Parts can run on different machines.
//! - `span-solve combine FILE... [--decks 8] --out FILE`: sums the parts (every up card exactly
//!   once), rebuilds the exact rationals by the Chinese remainder theorem and writes the result:
//!   the expected net of one unit staked, the expected total staked, and C, the expected cost per
//!   unit staked (`-net / staked`), each as a fraction in lowest terms and in decimal.
//!
//! The rebuild is checked twice: the fraction must agree with the floating-point shadow, and the
//! same integer must come out of every lane but one (so no residue is garbage).

use num_bigint::{BigInt, BigUint};
use num_integer::Integer;
use num_traits::{One, Signed, ToPrimitive, Zero};
use span_solver::num::{tables, LANES, V};
use span_solver::{fresh, solve, Pair, Part};
use std::fmt::Write as _;
use std::time::Instant;

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let decks: u16 = arg(&args, "--decks").map_or(8, |d| d.parse().expect("--decks"));
    let out = arg(&args, "--out").expect("--out FILE");
    match args.get(1).map(String::as_str) {
        Some("part") => {
            let ups: Vec<u8> = arg(&args, "--ups")
                .unwrap_or_else(|| "1,2,3,4,5,6,7,8,9,10".into())
                .split(',')
                .map(|u| u.parse().expect("an up card 1 to 10"))
                .collect();
            let start = Instant::now();
            let parts = solve(&fresh(decks), &ups);
            let secs = start.elapsed().as_secs_f64();
            let mut text = String::new();
            for p in &parts {
                let _ = writeln!(text, "{}", part_line(p, decks, secs));
            }
            std::fs::write(&out, text).expect("write the part");
            eprintln!("{} up cards in {secs:.1} s -> {out}", parts.len());
        }
        Some("combine") => {
            let files: Vec<&String> = args[2..]
                .iter()
                .take_while(|a| !a.starts_with("--"))
                .collect();
            combine(&files, decks, &out);
        }
        _ => {
            eprintln!(
                "span-solve part --ups 1,2 --out FILE | span-solve combine FILE... --out FILE"
            );
            std::process::exit(2);
        }
    }
}

fn join(r: &[u64; LANES]) -> String {
    r.iter().map(u64::to_string).collect::<Vec<_>>().join(",")
}

fn part_line(p: &Part, decks: u16, secs: f64) -> String {
    format!(
        "{{\"up\":{},\"decks\":{},\"net\":[{}],\"extra\":[{}],\"netF\":{:e},\"extraF\":{:e},\"deepest\":{},\"leaves\":{},\"secs\":{:.1}}}",
        p.up,
        decks,
        join(&p.sum.net.residues()),
        join(&p.sum.extra.residues()),
        p.sum.net.f,
        p.sum.extra.f,
        p.deepest,
        p.leaves,
        secs
    )
}

/// A crude reader for the lines `part_line` writes.
fn field<'a>(line: &'a str, name: &str) -> &'a str {
    let at = line
        .find(&format!("\"{name}\":"))
        .unwrap_or_else(|| panic!("no {name}"))
        + name.len()
        + 3;
    let rest = &line[at..];
    let end = if rest.starts_with('[') {
        rest.find(']').expect("]") + 1
    } else {
        rest.find([',', '}']).expect("end")
    };
    &rest[..end]
}

fn residues(text: &str) -> [u64; LANES] {
    let list: Vec<u64> = text
        .trim_matches(['[', ']'])
        .split(',')
        .map(|x| x.parse().expect("a residue"))
        .collect();
    list.try_into().expect("one residue a lane")
}

/// A value from plain residues (into Montgomery form via the tables' ratio: r = r · 1).
fn value(res: &[u64; LANES], f: f64) -> V {
    // Montgomery form of r is r·2^64 mod p: build it lane by lane from V arithmetic on whole
    // numbers, splitting r into base-1024 digits.
    let mut m = [0u64; LANES];
    for (i, slot) in m.iter_mut().enumerate() {
        let mut acc = V::ZERO;
        let mut r = res[i];
        let mut place = V::int(1);
        while r > 0 {
            acc = acc.add(V::int((r % 1024) as usize).mul(place));
            place = place.mul(V::int(1024));
            r /= 1024;
        }
        *slot = acc.m[i];
    }
    V { m, f }
}

fn falling(n: u64, k: usize) -> BigUint {
    (0..k as u64).fold(BigUint::one(), |a, i| a * BigUint::from(n - i))
}

/// The integer `v · d` from its residues, in `(-M/2, M/2]`, over the lanes named.
fn rebuild(v: &V, d: &BigUint, lanes: &[usize]) -> (BigInt, BigUint) {
    let t = tables();
    let res = v.residues();
    let mut x = BigUint::zero();
    let mut m = BigUint::one();
    for &i in lanes {
        let p = BigUint::from(t.p[i]);
        let r = (BigUint::from(res[i]) * (d % &p)) % &p;
        // x ≡ x (mod m), x ≡ r (mod p): x + m · ((r - x) · m^-1 mod p).
        let mi = m.modpow(&(&p - 2u32), &p);
        let diff = (&p + &r - (&x % &p)) % &p;
        let k = (diff * mi) % &p;
        x += &m * k;
        m *= p;
    }
    let half = &m >> 1;
    let signed = if x > half {
        BigInt::from(x) - BigInt::from(m.clone())
    } else {
        BigInt::from(x)
    };
    (signed, m)
}

fn lowest(n: BigInt, d: BigInt) -> (BigInt, BigInt) {
    let g = n.gcd(&d);
    let (mut n, mut d) = (n / &g, d / &g);
    if d.is_negative() {
        n = -n;
        d = -d;
    }
    (n, d)
}

fn decimal(n: &BigInt, d: &BigInt, places: u32) -> String {
    let neg = n.is_negative() != d.is_negative() && !n.is_zero();
    let (n, d) = (n.abs(), d.abs());
    let scaled = (&n * BigInt::from(10u32).pow(places)) / &d;
    let s = format!(
        "{:0>width$}",
        scaled.to_string(),
        width = places as usize + 1
    );
    let (int, frac) = s.split_at(s.len() - places as usize);
    format!("{}{}.{}", if neg { "-" } else { "" }, int, frac)
}

fn combine(files: &[&String], decks: u16, out: &str) {
    let mut sum = Pair {
        net: V::ZERO,
        extra: V::ZERO,
    };
    let mut seen = [false; 11];
    let mut deepest = 0usize;
    let mut leaves = 0usize;
    let mut secs: Vec<String> = Vec::new();
    let mut by_up: Vec<(u8, f64, f64)> = Vec::new();
    for f in files {
        let text = std::fs::read_to_string(f).expect("read a part");
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let up: u8 = field(line, "up").parse().expect("up");
            assert_eq!(field(line, "decks").parse::<u16>().expect("decks"), decks);
            assert!(!seen[usize::from(up)], "up card {up} twice");
            seen[usize::from(up)] = true;
            let nf: f64 = field(line, "netF").parse().expect("netF");
            let ef: f64 = field(line, "extraF").parse().expect("extraF");
            sum.net = sum.net.add(value(&residues(field(line, "net")), nf));
            sum.extra = sum.extra.add(value(&residues(field(line, "extra")), ef));
            deepest = deepest.max(field(line, "deepest").parse().expect("deepest"));
            leaves += field(line, "leaves").parse::<usize>().expect("leaves");
            secs.push(format!("{}:{}", up, field(line, "secs")));
            by_up.push((up, nf, ef));
        }
    }
    assert!(seen[1..=10].iter().all(|s| *s), "every up card once");
    let shoe: u64 = 52 * u64::from(decks);
    // Every path's chance has a denominator dividing (N)_deepest; a natural's 3 to 2 adds 2.
    let d = falling(shoe, deepest) * 2u32;
    let all: Vec<usize> = (0..LANES).collect();
    let (xn, m) = rebuild(&sum.net, &d, &all);
    // The net is at most 8 units and the stake at most 8: twice 16·d must fit under M.
    assert!(m > &d * 32u32, "too few lanes for this depth");
    let (xs1, _) = rebuild(&sum.extra, &d, &all);
    for skip in 0..LANES {
        let some: Vec<usize> = (0..LANES).filter(|i| *i != skip).collect();
        let (a, mm) = rebuild(&sum.net, &d, &some);
        let (b, _) = rebuild(&sum.extra, &d, &some);
        if mm > &d * 32u32 {
            assert_eq!(a, xn, "lane {skip} disagrees");
            assert_eq!(b, xs1, "lane {skip} disagrees");
        }
    }
    let di = BigInt::from(d.clone());
    let (en, ed) = lowest(xn.clone(), di.clone());
    // Staked = 1 + extra.
    let staked = xs1 + &di;
    let (sn, sd) = lowest(staked.clone(), di.clone());
    let (cn, cd) = lowest(-xn, staked);
    let ef = en.to_f64().unwrap_or(f64::NAN) / ed.to_f64().unwrap_or(f64::NAN);
    assert!(
        (ef - sum.net.f).abs() < 1e-9,
        "the fraction {ef} and the shadow {} differ",
        sum.net.f
    );
    let mut ups = String::new();
    by_up.sort_by_key(|u| u.0);
    for (i, (u, n, e)) in by_up.iter().enumerate() {
        let _ = write!(
            ups,
            "{}{{\"up\":{u},\"net\":{n:.12e},\"extra\":{e:.12e}}}",
            if i > 0 { "," } else { "" }
        );
    }
    let json = format!(
        "{{\n  \"rules\": \"{decks} decks, dealer stands on all 17s, 3 to 2, double any two incl. after split, split to 4 hands, split aces one card, peek under ace and ten, insurance declined; the engine's declared basic strategy\",\n  \"net\": {{\"num\": \"{en}\", \"den\": \"{ed}\", \"decimal\": \"{}\"}},\n  \"staked\": {{\"num\": \"{sn}\", \"den\": \"{sd}\", \"decimal\": \"{}\"}},\n  \"cost\": {{\"num\": \"{cn}\", \"den\": \"{cd}\", \"decimal\": \"{}\"}},\n  \"houseEdge\": \"{}\",\n  \"deepest\": {deepest},\n  \"dealerShoes\": {leaves},\n  \"lanes\": {LANES},\n  \"lanePrimes\": [{}],\n  \"secs\": \"{}\",\n  \"byUp\": [{ups}]\n}}\n",
        decimal(&en, &ed, 40),
        decimal(&sn, &sd, 40),
        decimal(&cn, &cd, 40),
        decimal(&(-en.clone()), &ed, 40),
        tables().p.iter().map(u64::to_string).collect::<Vec<_>>().join(","),
        secs.join(" "),
    );
    std::fs::write(out, &json).expect("write the result");
    print!("{json}");
}
