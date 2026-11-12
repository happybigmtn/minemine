//! `fair <game> [heats] [samples]`: the focal seat's paid rate over fair, for a person playing the
//! game's own best strategy and for a reader of the house, at a lone newcomer's table (seven house
//! seats) and at the public minimum (the game's minimum of house seats, the rest people). Three
//! seed sets; each figure is their mean with the three in brackets.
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
    let mut shapes = vec![("lone newcomer, 7 house", Shape { seats: 8, house: 7 })];
    if entry.house_min > 0 && entry.house_min < 7 {
        shapes.push((
            "public minimum",
            Shape {
                seats: 8,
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
    let game = args.get(1).map_or("dragon-tiger", String::as_str);
    let heats = args.get(2).and_then(|h| h.parse().ok()).unwrap_or(2_000);
    let samples = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(32);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    match game {
        "dragon-tiger" => run::<mine_dragon_tiger::DragonTiger>(game, heats, samples, threads),
        "highlow" => run::<mine_highlow::HighLow>(game, heats, samples, threads),
        "dream-catcher" => run::<mine_dream_catcher::DreamCatcher>(game, heats, samples, threads),
        "craps" => run::<mine_craps::Craps>(game, heats, samples, threads),
        "roulette" => run::<mine_roulette::Roulette>(game, heats, samples, threads),
        other => eprintln!("no game {other}"),
    }
}
