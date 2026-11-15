//! `fair <game> [heats] [samples]`: the focal seat's paid rate over fair, for a person playing the
//! table's published strategy and for a reader of the house, at a lone newcomer's table (every
//! other seat a house seat) and at the public minimum (the game's minimum of house seats, the rest
//! people), on the skill tables of `chain/skill`. Three seed sets; each figure is their mean with
//! the three in brackets.
use mine_fair::{measure, Fair, Role, Shape};
use mine_table::games;

fn run<G: Fair>(name: &str, heats: u64, samples: usize, threads: usize)
where
    G::State: Clone + Send + Sync,
{
    let entry = games::catalogue()
        .iter()
        .find(|g| g.name == name)
        .expect("a game");
    let seats = entry.seats.1;
    let mut shapes = vec![(
        "lone newcomer",
        Shape {
            seats,
            house: seats - 1,
        },
    )];
    if entry.house_min > 0 && entry.house_min < seats - 1 {
        shapes.push((
            "public minimum",
            Shape {
                seats,
                house: entry.house_min,
            },
        ));
    }
    for (label, shape) in shapes {
        for focal in [Role::Person, Role::Reader] {
            let sets: Vec<(f64, f64)> = [1u64, 2, 3]
                .iter()
                .map(|&s| measure::<G>(shape, focal, heats, s, samples, threads))
                .collect();
            let mean = |f: fn(&(f64, f64)) -> f64| sets.iter().map(f).sum::<f64>() / 3.0;
            println!(
                "{name}\t{label} ({} house, {} people)\t{focal:?}\tpaid/fair {:.2} ({:.2}, {:.2}, {:.2})\tpool/fair {:.2}",
                shape.house,
                shape.seats - shape.house,
                mean(|s| s.0),
                sets[0].0,
                sets[1].0,
                sets[2].0,
                mean(|s| s.1),
            );
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let game = args.get(1).map_or("skill-dragon-tiger", String::as_str);
    let heats = args.get(2).and_then(|h| h.parse().ok()).unwrap_or(2_000);
    let samples = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(32);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    match game {
        "skill-roulette" => run::<mine_skill::Roulette>(game, heats, samples, threads),
        "skill-dragon-tiger" => run::<mine_skill::DragonTiger>(game, heats, samples, threads),
        "skill-craps" => run::<mine_skill::Craps>(game, heats, samples, threads),
        "skill-blackjack" => run::<mine_skill::Blackjack>(game, heats, samples, threads),
        "skill-sprint" => run::<mine_skill::Sprint>(game, heats, samples, threads),
        "skill-the-well" => run::<mine_skill::Well>(game, heats, samples, threads),
        "skill-hold-the-line" => run::<mine_skill::HoldTheLine>(game, heats, samples, threads),
        other => eprintln!("no game {other}"),
    }
}
