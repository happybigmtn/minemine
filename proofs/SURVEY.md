<!-- The record behind docs/build/PROOF-TRIAL.md section 2. Written on 2026-11-11 by a research pass of the kernel lane from primary sources; nothing in it was installed or run. What was run is in README.md beside it. -->

# Survey: Rust verification tools and Bend, for the money-kernel proof trial

Compiled 2026-11-11. Nothing was installed or run; every claim below is from reading.

Evidence tags used throughout:

- **[P]** primary source read today: the tool's own repo, docs, release notes, GitHub API, crates.io API.
- **[S]** secondary source (search result, blog, paper abstract summary). Not checked against a primary source unless stated.
- **[K]** my own prior knowledge, not re-verified today. Treat as a lead, not a fact.
- **[E]** estimate. Disk sizes are all [E]: none was measured.

Local facts that constrain the choice [P, measured on this host]:

- `chain/rust-toolchain.toml` pins `channel = "1.97.1"`. A verifier whose pinned compiler is older than 1.97 may fail to build the kernel.
- Host: Linux x86_64, glibc 2.39, clang 18.1.3, gcc present.
- `/` has 17 GB free of 242 GB (94% used). Several of these tools pull a full nightly toolchain plus solvers.

---

## A. Rust tools

### A.0 Summary table

| Tool | Category | Latest release (date) | Last push | Compiler it pins | Unmodified cargo crate? | std `BTreeMap` |
|---|---|---|---|---|---|---|
| Kani | bounded model checking (CBMC), optional contracts | 0.68.0 (2026-09-16) | 2026-11-10 | nightly-2026-08-21 (for 0.68.0) | Yes: harnesses under `#[cfg(kani)]` | Executes the real std code; bounded |
| Verus | deductive, SMT (Z3) | 0.2026.11.02.8bf68ee (2026-11-02), weekly | 2026-11-11 | stable 1.99.1 + `rustc-dev` | No: `verus!{}` macro or `#[verus_spec]` attributes in the code | Specs in vstd since 2026-08; partial |
| Creusot | deductive, Why3 + SMT | 0.15.0 (2026-11-10) | 2026-11-11 | nightly-2026-08-03 | Mostly: attribute contracts, `creusot-std` dependency | No spec found (only HashMap/HashSet) |
| Prusti | deductive, Viper | nightly builds, v-2026-11-05-1804 | 2026-11-05 | nightly-2026-08-15 | Attribute contracts | Not checked |
| Aeneas + Charon | translation to Lean/F*/Coq/HOL4, interactive proof | nightly-2026.11.11 (daily) | 2026-11-11 | nightly-2026-09-17 (Charon) | Yes: code untouched, proofs live in Lean | No model found in its Lean library |
| hax | translation to Lean (via Aeneas), F*, Rocq, others | cargo-hax 0.5.0 (2026-11-09) | 2026-11-09 | nightly-2025-11-08 (engine backends) | Yes, optional `hax-lib` attributes | None found |
| Flux | refinement types (liquid-fixpoint + Z3) | no releases; build from `main` | 2026-11-09 | nightly-2026-10-22 | Attribute signatures | Not checked |
| rocq-of-rust | translation to Rocq, interactive proof | no releases | 2026-10-29 | nightly-2025-12-07 | Yes | Not checked |
| Gillian-Rust | separation-logic symbolic execution | none | 2025-05-21 | not checked | n/a | n/a |

Sources for the table [P]: GitHub REST API (`/repos/<r>`, `/releases`, `/commits`) and the `rust-toolchain(.toml)` file on each default branch, queried 2026-11-11; crates.io API for `kani-verifier`, `creusot-std`, `cargo-hax`, `hax-lib`, `vstd`, `prusti-contracts`.

Two repos have moved [P, GitHub API redirects]:

- `cryspen/hax` now resolves to `pereq-dev/hax`.
- `viperproject/prusti-dev` now resolves to `prusti/prusti`.

---

### A.1 Kani

- Repo: https://github.com/model-checking/kani (3,667 stars, pushed 2026-11-10) [P]
- Release: `kani-0.68.0`, 2026-09-16; the one before was 0.67.0 on 2026-01-16, an eight-month gap. https://github.com/model-checking/kani/releases [P]
- Paper: "Kani: A Model Checker for Rust", arXiv 2607.01504, submitted 2026-07-01. https://arxiv.org/abs/2607.01504 [P for existence and date; abstract read through a summariser]

**Category.** Bounded model checking: compiles MIR to CBMC. Contracts, loop contracts, quantifiers and stubbing extend it toward unbounded proofs, and all of those sit under "Experimental features" in the docs. https://model-checking.github.io/kani/ (SUMMARY.md) [P]

**Toolchain and install** [P, `docs/src/install-guide.md`, `kani-dependencies`]:

```bash
cargo install --locked kani-verifier
cargo kani setup          # downloads the Kani compiler and CBMC into ~/.kani
cargo kani                # in the crate
```

- Supported hosts: x86_64-unknown-linux-gnu, both macOS targets.
- 0.68.0 pins nightly-2026-08-21, CBMC 6.11.0, Kissat 4.0.1. `main` pins nightly-2026-10-23.
- The pin is newer than 1.97.1, so the kernel should compile under it. Not tested.
- Disk: roughly 2-3 GB under `~/.kani` plus the nightly toolchain [E].

**Rust subset** [P, `docs/src/rust-feature-support.md`, `loop-contracts.md`, 0.68.0 release notes]:

- Closures: yes. Closure types and trait objects: partial. Numeric types: yes (floats over-approximated). Concurrency and async: no. Stack unwinding: not supported (panics are reported as failures).
- Checks panics, arithmetic overflow and assertion failures without annotations [P, paper abstract].
- Loops: unwound to a bound by default (`#[kani::unwind(n)]`); an insufficient bound is reported as an unwinding-assertion failure rather than a silent pass.
- Loop contracts (`#[kani::loop_invariant]`, `-Z loop-contracts`) make a loop unbounded. Supported for `while`, `loop`, and `for` over array, slice, Iter, Vec, Range, StepBy, Chain, Zip, Map, Enumerate. `while let` is not supported. A `for` over a `BTreeMap` iterator is not on the supported list.
- Loop-contract caveats listed in the docs: inferred "loop modifies" can miss targets written by called functions; side effects in a contract are not checked and can make a proof unsound.
- `#[kani::loop_decreases]` is new in 0.68.0 with documented bugs (multi-dimensional measures, nested loops, measures like `n - i` evaluated once).
- 0.68.0 adds `BoundedArbitrary` for `BTreeMap` and `BTreeSet` (PR #4626), so a harness can ask for "any map of at most N entries".
- Function contracts (`requires`/`ensures`/`modifies`, `stub_verified`) exist and are experimental.

**Unmodified code?** Yes. Harnesses are ordinary functions under `#[cfg(kani)]` with `#[kani::proof]`, in the crate or in a separate module. The kernel source does not change. [P, install guide example]

**Industrial use:**

- Rust standard library verification: over 16,000 harnesses per code change. [P via paper abstract summary] https://github.com/model-checking/verify-rust-std
- Firecracker runs Kani harnesses in CI. [S, Amazon Science copy of the paper found by search]
- No blockchain or ledger use was found in today's searches. That is an absence of search hits, not evidence of absence.

**Limits that matter for us:**

- Proofs are bounded unless every loop on the path carries a contract. With a `BTreeMap` state, "for all states" becomes "for all maps of at most N entries".
- `BTreeMap` is executed as the real std B-tree (node arrays, raw pointers). Issue #1251 (2022, closed) "Hang on BTreeMap and VecMap insertion" was resolved by adding `#[kani::unwind(3)]`; the passing run reported 1,325 checks for a single insert. https://github.com/model-checking/kani/issues/1251 [P]
- Issue #1226 reports a nested-`Vec` flatten taking 65 minutes and 12.6 GB at unwind 6. https://github.com/model-checking/kani/issues/1226 [S, read through search summary]
- I found no Kani issue or doc that measures BTreeMap cost at realistic sizes. How far N can go on our kernel is unknown until tried.
- u128 arithmetic is bit-blasted; 128-bit multiply and divide are known to be expensive for SAT [K].

---

### A.2 Verus

- Repo: https://github.com/verus-lang/verus (3,642 stars, pushed 2026-11-11) [P]
- Release: weekly point releases; latest `release/0.2026.11.02.8bf68ee` (2026-11-02). Rolling pre-releases track `main`. [P]
- crates.io: `vstd 0.0.0-2026-11-08-0256`. [P]

**Category.** Deductive verification with SMT (Z3). Proofs are unbounded. The README states it is "under active development. Features may be broken and/or missing". [P]

**Toolchain and install** [P, `INSTALL.md`, `rust-toolchain.toml`]:

```bash
# download verus-<ver>-x86-linux.zip (36 MB) from the latest release, Ubuntu 24.04 x86_64 prebuilt
unzip verus-0.2026.11.02.8bf68ee-x86-linux.zip && cd verus-x86-linux
./verus            # prints the exact `rustup install <toolchain>` it needs
cargo verus verify # cargo-verus ships in the same zip
```

- `main` pins stable `1.99.1` with the `rustc-dev` component (not a nightly). Newer than 1.97.1.
- Z3 is bundled in the release zip [K].
- Disk: about 150 MB unpacked plus one extra toolchain, roughly 1.5 GB in total [E].

**Rust subset** [P, guide `features.md`, "Last Updated: 2026-05-13"; `overflow.md`; `iterators.md`]:

- Supported: functions, structs, enums, `loop`/`while`, `&mut`, closures, Vec, user traits, Box/Rc/Arc.
- Partially supported: `for`, iterators, trait objects, `as` casts, index expressions, const generics, standard traits (Clone, Ord, Add, From, ...), panic unwinding, multi-crate projects, mixing verified and unverified crates.
- Not supported: async, destructuring assignment, function pointer types, `Drop`, `Debug`/`serde::Serialize` derive, std `Mutex`/`RwLock`, I/O.
- Closures with mutable captures: not supported.
- Every loop needs an invariant. `for` loops work over any iterator that has a Verus spec; the invariant refers to a prophetic `iter.seq()` and `iter.index()`.
- Overflow: every executable arithmetic operation carries an obligation to prove it cannot overflow. `checked_add`/`checked_mul` have specs. Spec arithmetic uses unbounded `int`/`nat`.
- u128: integer types up to u128 are supported [K]; non-linear arithmetic (the rake multiply and divide) needs the `nonlinear_arith` prover mode or lemmas (guide pages `nonlinear.md`, `reference-prover-mode-nonlinear.md` exist) [P for the pages, K for the practice].

**std collections in vstd** [P, directory listing of `source/vstd/std_specs/`]:

- Files present: `vec.rs`, `btree.rs`, `hash.rs`, `vecdeque.rs`, `option.rs`, `result.rs`, `iter.rs`, `slice.rs`, `num.rs`, `cmp.rs`, `clone.rs` and others.
- `btree.rs` (1,981 lines) gives `BTreeMap` a `Map<K, V>` view and specs for: `new`, `default`, `insert`, `get`, `get_mut`, `contains_key`, `remove`, `len`, `is_empty`, `clear`, `clone`, `iter`, `keys`, `values`, and the `CursorMut` API (`lower_bound_mut`, `upper_bound_mut`, `next`, `prev`, `insert_after`, `remove_next`).
- Not found in `btree.rs`: `entry`, `range`, `iter_mut`, `values_mut`, `retain`, `pop_first`, `pop_last`, `first_key_value`, `into_iter`, `extend`.
- These specs are three months old and have had soundness fixes:
  - #2831 "vstd: add BTreeMap specifications", merged 2026-08-20.
  - #3029 "unsoundness in BTreeMap/BTreeSet specs", closed 2026-10-02.
  - #3225 "BTreeMap/BTreeSet specs need cmp-Equal to be ==", closed 2026-10-15.
  - #3086 "unsound Clone in BtreeMap/BtreeSet", **still open** (filed 2026-10-06).
  - https://github.com/verus-lang/verus/issues/3086
- The specs are `assume_specification`: std's B-tree is trusted, not verified.

**Unmodified code?** No, but close [P, guide `exec_attr.md`, `cargo_verus.md`]:

- Default style wraps code in the `verus!{ ... }` macro.
- `#[verus_spec(requires ... ensures ...)]` attributes plus `proof!{}` blocks attach specs to ordinary Rust; a normal `cargo build` erases them. The guide presents this as the route for existing projects.
- A crate opts in with `vstd` as a dependency and `[package.metadata.verus] verify = true`. Normal `cargo` commands still work.
- Loop invariants have to sit at the loop, so the kernel source is edited either way.

**Industrial use** [P, https://verus-lang.github.io/verus/publications-and-projects/ fetched today, project names only]:

- Atmosphere (verified kernel), Anvil (Kubernetes controllers), VeriSMo (confidential-VM security module), Vest (parsing and serialisation), IronKV, persistent-memory storage systems, Asterinas OSTD.
- Amazon and AWS appear in the page's news section. A secondary article says Verus was used on the AWS Nitro Isolation Engine [S, not confirmed].
- No financial or blockchain project was found on that page by keyword.

**Limits that matter for us:**

- BTreeMap coverage is partial and young. Code using `entry()`, `iter_mut()`, `range()` or `retain()` must be rewritten or given local `assume_specification`s (which enlarge the trusted base).
- "Sum of all balances" is a fold over a `Map`; proving it changes by exactly the delta on `insert` needs induction lemmas that we would write. I did not find a ready-made map-sum lemma today (not searched exhaustively).
- Iterator adaptor chains (`map`/`filter`/`sum`) are "partially supported"; explicit loops are the safe shape.

---

### A.3 Creusot

- Repo: https://github.com/creusot-rs/creusot (1,959 stars, pushed 2026-11-11) [P]
- Release: CHANGELOG and crates.io show 0.15.0 on 2026-11-10; the GitHub releases API still listed v0.14.0 (2026-10-12) as newest. [P]

**Category.** Deductive. Translates Rust to Coma, Why3's intermediate language, and discharges conditions with SMT solvers. Unbounded. The CHANGELOG header says it "is still very experimental software, you should expect some obscure crashes and missing features". [P]

**Toolchain and install** [P, README]:

```bash
# needs rustup and opam
git clone https://github.com/creusot-rs/creusot && cd creusot
./INSTALL
cargo creusot --help
```

- Pins nightly-2026-08-03. Newer than 1.97.1.
- Installs Why3, why3find and solvers through opam (0.15.0 bumps Z3 to 5.3.2).
- Disk: opam switch plus solvers plus nightly, roughly 3-5 GB [E].

**Rust subset** [P for what is listed, K for the rest]:

- Verifies absence of panics, overflows and assertion failures by default; contracts in the Pearlite language via attributes (`#[requires]`, `#[ensures]`, `#[invariant]`). [P, README]
- Loops need invariants; iterators are specified with a `produces` relation; mutable borrows use prophecies [K].
- `creusot-std/src/std/` has specs for vec, slice, option, result, iter, num, ops, cmp, boxed, deque, rc, sync, string and `collections/` [P, directory listing].
- `collections/` contains only `hash_map.rs` and `hash_set.rs`. A GitHub code search for `BTreeMap` under `creusot-std` hit one file, `logic/fmap.rs`. No std `BTreeMap` spec was found. [P]
- 0.15.0 adds extern specs for unsigned `Div`/`Rem` and big-integer literals in Pearlite. [P, CHANGELOG]

**Unmodified code?** Mostly. Contracts are attributes on normal Rust in a normal cargo crate; the crate depends on `creusot-std`. Loop invariants are attributes at the loop [K].

**Industrial use** [P, README]: CreuSAT (verified SAT solver), Krabka (Kafka broker with key safety algorithms verified), and "another big project is in the works".

**Limits for us:** no `BTreeMap` spec means writing and trusting our own extern specs for every map method the kernel calls. That is the main cost.

---

### A.4 Prusti

- Repo: https://github.com/prusti/prusti (1,835 stars, pushed 2026-11-05) [P]
- Releases: automated pre-release builds, latest `v-2026-11-05-1804`; `prusti-contracts 0.3.3` on crates.io, 2026-10-29. [P]
- Recent commits are CI and test maintenance (2026-10-27 to 2026-11-05). [P]

**Category.** Deductive, on the Viper infrastructure. The README calls it "a prototype verifier". [P]

**Toolchain and install** [P, README]: precompiled binaries for Ubuntu from GitHub releases, or `./x.py setup && ./x.py build --release`; provides `cargo-prusti` and `prusti-rustc`. Pins nightly-2026-08-15. Needs a Java runtime for Viper [K]. Disk about 1-2 GB plus nightly [E].

**Subset** [P, README]: checks overflow and panics by default; preconditions, postconditions, loop invariants, external specs by attribute. Historically weak on closures, iterators and std collections [K, not re-checked].

**Industrial use:** none found today.

**Fit:** not a candidate. Nothing I read suggests collection support comparable to Verus.

---

### A.5 Aeneas and Charon

- Repos: https://github.com/AeneasVerif/aeneas (1,190 stars), https://github.com/AeneasVerif/charon (482 stars); both pushed 2026-11-11, daily nightly tags. [P]

**Category.** Translation. Charon turns a crate's MIR into LLBC; Aeneas turns that into a pure functional program in Lean, F*, Coq or HOL4. Proofs are written interactively in the proof assistant. Lean and HOL4 are named as the most mature backends. [P, README]

**Toolchain and install** [P, README]:

```bash
# needs OCaml 5 via opam, rustup, and Lean (elan) for the Lean backend
opam switch create 5.3.0
git clone https://github.com/AeneasVerif/aeneas && cd aeneas
opam install src --deps-only --with-test
make setup-charon && make
# in the crate:
charon cargo --preset=aeneas
./bin/aeneas -backend lean <crate>.llbc
```

- Charon pins nightly-2026-09-17. Newer than 1.97.1.
- hax 0.4.0+ can drive this pipeline and downloads prebuilt Charon and Aeneas binaries, which avoids the opam build (see A.6).
- Disk: opam switch, Lean toolchain and a Mathlib cache, roughly 6-10 GB [E]. This is a real concern with 17 GB free.

**Subset** [P, README "Targeted Subset And Current Limitations"]:

- A subset of safe Rust. Unsafe code and concurrency are not supported.
- Not yet supported: `return` inside nested loops, `break`/`continue` to an outer loop; instantiating a generic type with a mutable reference (for example `id(&mut x)`).
- External definitions (anything from std without a model) come out as a template file that the user fills with hand-written Lean models.
- A GitHub code search for `BTreeMap` under `backends/lean` returned 0 hits. So `BTreeMap` operations would have to be modelled by hand, as axioms about std. [P for the search; code search can miss, so "probably absent"]
- Loops become recursive functions; no loop invariants as such, the proof is by induction in Lean. Arithmetic is modelled with overflow as failure in a result monad [K].

**Unmodified code?** Yes. This is the tool's main selling point: the Rust is not annotated, and the specification and proofs live in Lean files. [P, Microsoft blog as summarised: "verifies the Rust code as engineers write it"]

**Industrial use:**

- Microsoft SymCrypt: ML-KEM and SHA-3 in Rust verified with Aeneas and Lean; 16.7 KLOC of Rust; safety, panic-freedom and functional correctness. arXiv 2609.15648 and https://www.microsoft.com/en-us/research/blog/verifying-rust-cryptography-in-symcrypt-from-standards-to-code/ [S, read through search summaries]
- Signal Shot (verifying Signal's Rust with Lean), Google jxl-rs panic-freedom, Google zerocopy "Anneal": listed in Lean talks. https://lean-lang.org/use-cases/aeneas [S]
- Runtime Verification report on a Rust-to-Lean pipeline with AI provers, arXiv 2605.30106. [S]
- "Hermes" as a Google/Aeneas tool: no source found. The matching project appears to be called Anneal [S].

**Limits for us:** interactive Lean proofs and a hand-written `BTreeMap` model are a lot for one week. The demonstrated uses are array-and-integer cryptography, not map-heavy state machines.

---

### A.6 hax

- Repo: https://github.com/pereq-dev/hax (was `cryspen/hax`; 506 stars, pushed 2026-11-09) [P]
- Release: `cargo-hax-v0.5.0`, 2026-11-09. `hax-lib 0.5.0` has 5.2 M crates.io downloads. [P]

**Category.** Translation to proof assistants. Backends [P, README table]:

- Lean via Charon + Aeneas: "active dev", recommended for Lean.
- F*: "stable".
- Rocq, ProVerif, SSProve, EasyCrypt: "experimental".

**Toolchain and install** [P, README]:

```bash
cargo install --locked cargo-hax      # or: cargo binstall cargo-hax (needs glibc 2.35+)
cargo hax into lean                   # downloads prebuilt Charon and Aeneas on demand
```

- For the Lean backend only the `cargo-hax` binary is needed, built on stable.
- F* and the other backends need the engine: opam (OCaml 5.4.1), nodejs, jq, and a compiler pinned at nightly-2025-11-08. That pin is older than our 1.97.1, so the F* route may not compile the kernel. Not tested.
- Linux x86_64 and aarch64 are supported.

**Subset.** "A large subset of Rust" [P]. Historically functional-style code without `&mut` in awkward positions, with loops rewritten to folds [K]. A code search for `BTreeMap` under `hax-lib` hit only an SSProve TODO file [P].

**Unmodified code?** Yes; `hax-lib` attributes are optional.

**Industrial use:** Cryspen's libcrux (verified cryptography) and related protocol work [K]. Nothing financial found.

**Fit:** for our purpose it is a front door to Aeneas; the same limits apply.

---

### A.7 Flux

- Repo: https://github.com/flux-rs/flux (940 stars, pushed 2026-11-09). No tagged releases. [P]

**Category.** Refinement types checked with liquid-fixpoint and Z3. Lightweight: indices on types, with invariants largely inferred [P for the category, K for inference].

**Install** [P, `book/src/guide/install.md`]:

```bash
curl -fsSL https://raw.githubusercontent.com/flux-rs/flux/main/install.sh | bash
# or: git clone https://github.com/flux-rs/flux && cd flux && cargo xtask install
```

Needs `liquid-fixpoint` and Z3 4.15+ on PATH. Pins nightly-2026-10-22. Docs say building from source is the only way to use it.

**Use:** one of the accepted tools in the Rust std verification effort [P, verify-rust-std README].

**Fit:** good for bounds and simple numeric refinements. A conservation law over a map sum is outside what refinement types express comfortably [K]. Not a candidate for these three invariants.

---

### A.8 rocq-of-rust (formerly coq-of-rust)

- Repo: https://github.com/formal-land/rocq-of-rust (1,197 stars, pushed 2026-10-29). No releases. [P]

**Category.** Translation of THIR to Rocq, then "linking" and "simulation" steps done by hand before proofs. The README says the tool "is a work in progress in many parts". [P]

**Toolchain:** pins nightly-2025-12-07, older than 1.97.1. Needs Rocq through opam.

**Industrial use** [P, README]: ongoing verification of Revm (Rust EVM), funded by the Ethereum Foundation; development also funded by Aleph Zero. This is the only tool here whose flagship target is blockchain code.

**Fit:** the translation is low level and the proof effort per line is high. Not a one-week tool.

---

### A.9 Gillian-Rust

- Repo: https://github.com/GillianPlatform/gillian-rust (7 stars, last push 2025-05-21, no releases). [P]
- Research prototype for unsafe Rust using separation logic, designed to pair with Creusot [K]. Dormant for 18 months. Not a candidate.

---

### A.10 Others checked

| Tool | State today | Relevance |
|---|---|---|
| Crux-mir (Galois) | `crux-v0.12`, 2026-01-29; repo pushed 2026-11-03. https://github.com/GaloisInc/crucible [P] | Symbolic execution of Rust tests; bounded, like Kani. No advantage for us [K]. |
| ESBMC | v8.6, 2026-10-15; pushed 2026-11-11. https://github.com/esbmc/esbmc [P] | Reaches Rust through "GOTO Transcoder" on Kani's output; accepted in verify-rust-std [P]. Bounded. |
| VeriFast | Accepted in verify-rust-std; solved the `linked_list` challenge [P]. | Separation logic for unsafe code. Our kernel has no unsafe. |
| KMIR | Accepted in verify-rust-std [P]. | K-framework MIR semantics. Not assessed. |
| Soteria | arXiv 2511.08729, symbolic execution library with a Rust front end [S]. | Research. Not assessed. |
| Dafny | GitHub API listed v4.11.0 (2025-08-25) as the newest tagged release; repo pushed 2026-11-08 [P, release list may be incomplete]. | Does not verify Rust. It can compile Dafny to Rust [K]. Would mean rewriting the kernel. |
| SeaHorn | Not checked beyond a 404 on a guessed repo name. | LLVM-level; no current Rust story found. |
| verify-rust-std | https://github.com/model-checking/verify-rust-std, pushed 2026-11-09 [P] | Challenge 4, "Memory safety of BTreeMap's `btree::node` module", is still **open**. The B-tree we would rely on is not yet verified by anyone. |

A Rust Foundation write-up says Verus, Creusot, KRust and RAPx were under review for the std effort [S].

---

## B. Bend

### B.1 What "Bend" is today

The name now refers to **Bend 2**, a different language from the 2024 Bend. [P]

- `HigherOrderCO/Bend` redirects to **https://github.com/bendlang/bend** (24,984 stars, pushed 2026-11-10).
- Repo description: "Bend 2: a fast language that blocks AI mistakes via proof."
- Latest release: **v2.0.40, 2026-11-06**. Earliest tag: v2.0.8, 2026-09-18. 33 releases in eight weeks.
- Announced by Victor Taelin on 2026-09-17 [S: https://akitaonrails.com/en/2026/09/19/new-ai-language-just-released-bend-2/ and https://ai-tldr.dev/releases/bendlang-bend-2/].
- `HigherOrderCO/Bend2` carries the description "Bend 2 moved to github.com/bendlang/bend". [P]
- Implementation language reported by GitHub: TypeScript; Apache-2.0. [P]
- README "Limitations": "Bend 2 is a new language. Bend 1 programs and HVM do not carry over." [P]

**Bend 1** (the HVM2 language) [P, crates.io]:

- `bend-lang 0.2.38`, last published 2025-02-23. `hvm 2.0.22`, last published 2024-08-09.
- Installed with `cargo install hvm bend-lang`; `bend run-c` needs a C compiler [K].
- Numbers are `u24`, `i24`, `f24` (the 0.2.38 docs page `native-numbers.md` shows `u24/to_f24`, `i24/to_u24`). [P]
- Untyped or lightly typed; no proof checking of any kind [K].
- Bend 1 is not what the bendlang repo ships any more. An "attempt in Bend 1" would be test-only and limited to 24-bit numbers.

**HVM** [P, GitHub API]: HVM1 and HVM2 repos last pushed 2026-09-16 (renames); HVM3 last pushed 2026-01-29; HVM4 last pushed 2026-05-30. Bend 2 does not run on HVM: its targets are C, Metal, CUDA and JavaScript [P, README]. A secondary source says interaction nets were dropped for speed [S].

### B.2 Does Bend 2 check proofs? Yes.

All from the README and `guide/GUIDE.md` at `bendlang/bend` HEAD, read today [P]:

- "Syntax == Python + dependent types". Types are terms; a proposition is a type and a proof is a `def` of that type.
- `law name:` declares a universally quantified claim (`for x: T` ... `{a == b : T}`); a `def` of the same name proves it.
- `{==}` proves an equality when both sides compute to the same term. `%e : P` rewrites with an equation. Matching refines the goal. A recursive call is the induction hypothesis. `exs y: T` asks for a witness.
- Convention: `LAWS.bend` states laws, `PROOF.bend` proves them. `bend PROOF.bend` prints `ALL PROOFS CHECK` or `SOME PROOFS FAIL`.
- `bend PROOF.bend --verdict` rechecks with a small kernel, BendTT, whose soundness and termination are proven in Lean (`bend2/bendtt.lean`; paper `paper/BendTT.pdf`).
- Recursion must terminate (structural, checked left to right over arguments); `@unsafe` turns the check off, and `--verdict` refuses proofs that rely on `@unsafe` or foreign code.
- The README's own example of a law is "the sum of all balances must be zero".

Caveats, in the project's own words [P, README "Limitations"]:

- "Bend has no tactics or proof search; proving theorems takes extra effort."
- "Everything is annotated and nothing is inferred, so code is verbose."
- "No type classes, no traits, and no macros beyond compile-time templates."
- "Values are affine: closures and arrays cannot be shared."
- "Computed matches (`match f(x)`) aren't supported." No `if`-`then`-`else` syntax.
- "The compiler (not kernel) is 99% AI-written and not yet fully audited."
- "The checker has no proof and may have bugs; `--verdict` uses a proven kernel."
- "`--verdict` checks the translated terms, the parser and translation into the kernel are not proven."
- "Laws are proven about Bend's semantics. The backends can still differ."
- "No test framework and no documentation beyond the guide."
- "BEND IS YOUNG. EXPECT BUGS".

The v2.0.40 notes include a fix for a checker hang (a file that ran past 900 s now checks in 3.3 s), which shows the checker is still being debugged. [P]

Speed claims against Lean, Rocq, Agda and Isabelle are the project's own charts; no independent benchmark was found [S].

### B.3 Integer types

[P, README and guide]

- "Numbers are Nat, U32 and F32 only: no U64, I64 or F64".
- `Nat` is the unbounded natural, defined by `0n` and `1n+p`. Base-library `Nat.add`, `Nat.sub`, `Nat.mul`, `Nat.divmod` are structural recursions on that shape (`bend2/base.bend` lines 725-770).
- "A `Nat` literal past `256n` is `U32.to_nat(n)` underneath, up to `4294967295n`."
- `U32` arithmetic wraps (the base library proves laws such as `U32.add_comm`); array "indexes wrap around".
- How `Nat` is represented at run time (unary or packed) I did not establish. The guide says a `Nat` crosses to JavaScript "as a number".

Consequences for money:

- There is no native 64-bit or 128-bit integer. One billion MINE with any decimal places does not fit in `U32` (max about 4.29e9).
- For proofs, `Nat` is the natural choice: laws are proven symbolically, so the size of concrete values does not matter. But `Nat` has no upper bound, so the model does not capture Rust's u64/u128 overflow behaviour.
- To mirror overflow one would model u64 as two `U32` limbs or as a `Nat` with an explicit `< 2^64` side condition, and prove the bound. That is extra work with no library support found.
- `Nat.sub` saturates at zero, so subtraction needs explicit "enough balance" hypotheses.

### B.4 Collections

[P, `bend2/base.bend`]: `List`, `Array`, `Maybe`, `Result`, `String` and a `Map` whose `Map.put` takes `key: String` (a bit-trie over string keys). No ordered map over arbitrary keys was found. Account maps would be modelled as `List` of pairs or a function, with our own lemmas. "Base is small: expect to write helpers other languages ship built in."

### B.5 Install and run on Linux x86_64

[P, README, `install.sh` read today]

```bash
curl -fsSL https://bend-lang.com/install.sh | sh    # installs to ~/.bend, no sudo
bend guide
bend PROOF.bend            # check
bend PROOF.bend --verdict  # recheck with the Lean-proven kernel
```

- The script downloads `bend-2.0.40-linux-x64.tar.gz` (36 MB) from GitHub releases, verifies a sha256 embedded in the script, and unpacks to `$BEND_HOME` (`~/.bend`).
- The installed binary contacts bend-lang.com once a day for a version check (sends its version, OS, CPU type); `BEND_NO_TELEMETRY=1` disables it.
- Checking proofs needs no C compiler. Native binaries need clang 14+ (clang 19+ for the `!` parallel operator) and glibc 2.34+. This host has clang 18.1.3 and glibc 2.39, so checking and plain native builds should work; `!` would not. Not tested.
- "No Windows (WSL works)". "Bend works best on the back-end, on Linux or macOS."

### B.6 Kind, Kind2, SupGen, NeoGen

- https://github.com/HigherOrderCO/Kind ("A modern proof language", 3,764 stars): last commit 2024-12-09 ("small-changes-for-bend"), last release v2.0.3-alpha on 2022-12-01. Dormant. [P]
- Bend 2 appears to be where that proof-language line ended up (dependent types, laws, BendTT) [my inference from P facts].
- SupGen and NeoGen: guessed repo names (`VictorTaelin/SupGen`, `HigherOrderCO/NeoGen`) returned 404. Not investigated further; no finding either way.
- The `bendlang` org has three repos: `bend`, `.github`, and `checker-eval` (description: "Opus 5.5 proves 20/20 Bend tasks with Bend's checker, 0/20 without"). [P]

### B.7 What "attempt the same in Bend" can mean today

1. **(i) Proving in Bend itself: possible, in Bend 2.** Write a Bend model of `apply`, state the three invariants as laws in `LAWS.bend`, prove them in `PROOF.bend`, and gate on `bend PROOF.bend --verdict`. This is real, unbounded, machine-checked proof.
2. **(ii) Bend2/Kind as a separate thing: no longer a distinction.** Bend 2 is Bend. Kind is dormant.
3. **(iii) Executable model with exhaustive small-domain testing: the fallback**, and the only option under Bend 1.

What option (i) does and does not give:

- It proves laws about a **Bend re-implementation**, not about the Rust kernel. Nothing translates Rust to Bend. The link to the Rust code would be by inspection or by differential testing.
- Money as `Nat` proves conservation in unbounded arithmetic; u64/u128 overflow is out of the model unless added by hand.
- Invariant 3 (a game cannot touch a balance) can be stated as a law that a game step leaves the balance component equal. It cannot express Rust's crate privacy.
- No tactics and no inference: proofs are manual term-level rewrites. A 2% rake law needs division-and-remainder lemmas over `Nat` that may not exist in Base.
- The toolchain is eight weeks old, with a checker the authors say may have bugs. `--verdict` narrows the trusted base to the Lean-proven kernel plus an unproven translation.

A reasonable scope for a first attempt: conservation for a single transfer and for a list of transfers over `Nat`, and the rake law for one table. Whether that fits in the week alongside the Rust trial is uncertain.

---

## C. Recommendation

### C.1 The three invariants against the kernel's shape

| Invariant | What kind of statement | Consequence |
|---|---|---|
| 1. Total supply conserved across `apply` | For all states and inputs; a sum over every entry of a `BTreeMap` | Needs quantification over an unbounded map. A model checker gives it up to N entries; a deductive tool gives it for all, at the price of loop invariants and sum lemmas. |
| 2. A table pays out its pool less a 2% rake, exactly | Integer arithmetic with multiply and divide, a sum over a `Vec` of payouts | Non-linear arithmetic. SMT needs hints; bit-blasting 128-bit divide is slow. Rounding remainder must be specified. |
| 3. A game crate cannot touch a balance | A wall: privacy and the crate dependency graph | rustc already enforces this if balances are private to the kernel crate and `unsafe` is forbidden. No verifier adds much. A verifier can add a frame condition: "after a game call, balances are unchanged". |

### C.2 Tool fit

| Tool | (1) Three invariants on the real code in a week | (2) Scale to the whole kernel | Main risk |
|---|---|---|---|
| **Verus** | Likely for 2 and the frame form of 3; plausible for 1 if the kernel's map use stays within `new/get/get_mut/insert/remove/contains_key/iter/len` | Yes in principle: unbounded, modular contracts, projects of tens of KLOC exist | Source must carry Verus annotations; BTreeMap specs are three months old with one open unsoundness issue; map-sum lemmas are ours to write |
| **Kani** | Very likely, but bounded: N accounts, K inputs per block | Bounded only, unless loop contracts are added everywhere, and `for` over BTreeMap iterators is not on the supported list | BTreeMap cost in CBMC is unmeasured for us; the result is "no counterexample up to N", not a proof for all states |
| Aeneas (+ hax) | Unlikely in a week: hand-written `BTreeMap` model plus interactive Lean | Yes, and on untouched code; 16.7 KLOC precedent | Proof-engineering effort; disk footprint; no map precedent found |
| Creusot | Possible for 2; 1 needs our own BTreeMap extern specs | Plausible | No BTreeMap spec; self-described as very experimental |
| Prusti, Flux, rocq-of-rust, Gillian-Rust | No | No | See sections above |

### C.3 Pick

**Verus**, with **Kani** as runner-up.

Why Verus:

- It is the only tool surveyed that both proves for all states and ships specs for std `BTreeMap` and `Vec`.
- It pins a stable compiler newer than ours and installs from a 36 MB zip, which suits a host with 17 GB free.
- `#[verus_spec]` attributes let the kernel stay a normal cargo crate that builds with plain `cargo build`.
- It checks overflow on every arithmetic operation, which is what an integer-money kernel wants proven anyway.
- The proof style (contracts per function, invariants per loop) composes, so the three trial invariants become the first lemmas of a whole-kernel proof instead of throwaway harnesses.

Why Kani is the runner-up and not the pick:

- It is the fastest route to a result on completely unmodified code, and it would be my pick if a bounded result is acceptable for the trial.
- It does not meet goal (2) for this shape: the state is a map of unbounded size and the loop-contract path does not cover BTreeMap iteration.
- If the Verus trial stalls by mid-week, Kani harnesses for the same three properties are a credible fallback, and the two are not exclusive.

### C.4 What I am unsure of

- I ran none of these tools on the kernel. Fit is judged from docs, release notes and issue trackers.
- I did not read the kernel to count which `BTreeMap` methods it calls. If it leans on `entry()`, `iter_mut()`, `range()` or `retain()`, the Verus estimate gets worse and Kani's relative position improves.
- The open Verus issue #3086 (unsound `Clone` spec for BTreeMap) matters if `apply` clones the state map.
- Whether a week is enough for invariant 1 in Verus depends on the map-sum lemmas. That is the item most likely to overrun.
- Kani's cost on BTreeMap at N of 4 to 8 entries is unknown; the only data point found is 1,325 checks for one insert in 2022.
- Disk sizes are estimates. With 17 GB free, Verus and Kani both fit; an Aeneas/Lean/Mathlib setup may not fit alongside them.
- Industrial-use claims marked [S] were not confirmed against primary sources. I found no ledger or blockchain kernel verified with Verus or Kani; rocq-of-rust on Revm is the only blockchain precedent found.
- Bend 2 is eight weeks old. Everything in section B could change within a release or two.

---

## Sources

Primary, read 2026-11-11:

- https://github.com/model-checking/kani , `/releases` , `docs/src/install-guide.md` , `docs/src/rust-feature-support.md` , `docs/src/reference/experimental/loop-contracts.md` , `rust-toolchain.toml` , `kani-dependencies` (tag `kani-0.68.0`)
- https://github.com/model-checking/kani/issues/1251 , https://github.com/model-checking/kani/pull/4626
- https://github.com/model-checking/verify-rust-std (README)
- https://github.com/verus-lang/verus , `INSTALL.md` , `rust-toolchain.toml` , `source/vstd/std_specs/btree.rs` , `source/docs/guide/src/{features,exec_attr,cargo_verus,iterators,overflow}.md`
- https://verus-lang.github.io/verus/guide/ , https://verus-lang.github.io/verus/publications-and-projects/
- https://github.com/verus-lang/verus/issues/3086 , `/issues/3029` , `/pull/2831` , `/pull/3225`
- https://github.com/creusot-rs/creusot (README, CHANGELOG.md, `rust-toolchain`, `creusot-std/src/std/`) , https://guide.creusot.rs
- https://github.com/prusti/prusti (README, `rust-toolchain`)
- https://github.com/AeneasVerif/aeneas (README) , https://github.com/AeneasVerif/charon (`charon/rust-toolchain`)
- https://github.com/pereq-dev/hax (README, `rust-toolchain.toml`) , https://hax.cryspen.com/manual/
- https://github.com/flux-rs/flux (README, `book/src/guide/install.md`, `rust-toolchain.toml`) , https://flux-rs.github.io/flux
- https://github.com/formal-land/rocq-of-rust (README, `rust-toolchain`)
- https://github.com/GillianPlatform/gillian-rust
- https://github.com/GaloisInc/crucible , https://github.com/esbmc/esbmc , https://github.com/dafny-lang/dafny
- https://github.com/bendlang/bend (README, `guide/GUIDE.md`, `bend2/base.bend`, releases) , https://bend-lang.com/install.sh
- https://github.com/HigherOrderCO/Kind , https://github.com/HigherOrderCO/Bend2 , https://github.com/HigherOrderCO/HVM3 , https://github.com/HigherOrderCO/HVM4
- https://crates.io/crates/bend-lang , https://crates.io/crates/hvm , https://crates.io/crates/kani-verifier , https://crates.io/crates/vstd , https://crates.io/crates/creusot-std , https://crates.io/crates/cargo-hax
- https://docs.rs/crate/bend-lang/0.2.38/source/docs/native-numbers.md
- https://arxiv.org/abs/2607.01504

Secondary:

- https://akitaonrails.com/en/2026/09/19/new-ai-language-just-released-bend-2/
- https://ai-tldr.dev/releases/bendlang-bend-2/
- https://arxiv.org/pdf/2609.15648 (Aeneas, Rust and Lean on SymCrypt)
- https://www.microsoft.com/en-us/research/blog/verifying-rust-cryptography-in-symcrypt-from-standards-to-code/
- https://lean-lang.org/use-cases/aeneas , https://lean-lang.org/presentations/20260604_DFMD/
- https://arxiv.org/abs/2605.30106 (Runtime Verification, Rust-to-Lean pipeline)
- https://arxiv.org/pdf/2511.08729 (Soteria)
- https://github.com/model-checking/kani/issues/1226
- https://cdn.amazon.science/05/be/d3a0c9c241e1b6ffbf5b2e6eddb4/scipub-approval152129-47347564-kani-a-model-checker-for-rust.pdf
- https://rustfoundation.org/?p=120341 (std verification contest write-up)
