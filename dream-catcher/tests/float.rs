//! The whole-number doubles against the machine's: the same IEEE 754 operations the TypeScript's
//! `layout` makes, on every wheel an option allows up to six faces of a few panes, and on many
//! drawn at random.
use mine_core::Rng;
use mine_dream_catcher::{float::Double, layout, Pane};

/// `wheel.ts`'s `layout`, in f64 exactly as the TypeScript writes it.
fn layout_f64(panes: &[i64], multis: &[i64]) -> Vec<Pane> {
    let kinds: Vec<(i64, Pane)> = panes
        .iter()
        .enumerate()
        .map(|(f, &n)| (n, Pane::Face(f)))
        .chain(multis.iter().map(|&t| (1, Pane::Times(t))))
        .collect();
    let mut slots: Vec<(f64, usize, Pane)> = Vec::new();
    for (kind, &(count, pane)) in kinds.iter().enumerate() {
        let offset = ((kind as f64 * 0.618034) % 1.0) / count as f64;
        for i in 0..count {
            slots.push((i as f64 / count as f64 + offset, kind, pane));
        }
    }
    slots.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap().then(a.1.cmp(&b.1)));
    slots.into_iter().map(|(_, _, p)| p).collect()
}

fn value(d: Double) -> f64 {
    d.m as f64 * 2f64.powi(d.e)
}

#[test]
fn each_operation_gives_the_machines_double() {
    let mut rng = Rng::seeded(7);
    for _ in 0..200_000 {
        let k = rng.int(12);
        let c = 1 + rng.int(60);
        let i = rng.int(c);
        let x1 = Double::int(k).times(mine_dream_catcher::float::GOLDEN);
        assert_eq!(value(x1), k as f64 * 0.618034);
        let x3 = x1.frac().over(c);
        assert_eq!(value(x3), (k as f64 * 0.618034 % 1.0) / c as f64);
        let at = Double::int(i).over(c).plus(x3);
        assert_eq!(
            value(at),
            i as f64 / c as f64 + (k as f64 * 0.618034 % 1.0) / c as f64
        );
    }
}

#[test]
fn the_ring_is_the_typescripts_for_every_wheel_tried() {
    let mut rng = Rng::seeded(11);
    let mut tried = 0;
    for _ in 0..20_000 {
        let faces = 2 + rng.int(5) as usize;
        let panes: Vec<i64> = (0..faces).map(|_| 1 + rng.int(60) as i64).collect();
        let multis: Vec<i64> = (0..rng.int(7)).map(|_| 2 + rng.int(9) as i64).collect();
        assert_eq!(
            layout(&panes, &multis),
            layout_f64(&panes, &multis),
            "{panes:?} {multis:?}"
        );
        tried += 1;
    }
    // Every wheel of two to four faces with one to twelve panes each and up to three multipliers.
    for faces in 2..=4u32 {
        for code in 0..12i64.pow(faces) {
            let panes: Vec<i64> = (0..faces).map(|f| 1 + code / 12i64.pow(f) % 12).collect();
            for m in 0..=3 {
                let multis = vec![2; m];
                assert_eq!(layout(&panes, &multis), layout_f64(&panes, &multis));
                tried += 1;
            }
        }
    }
    assert_eq!(layout(&[9, 6, 3, 2, 1, 1], &[2, 3]).len(), 24);
    println!("{tried} wheels");
}
