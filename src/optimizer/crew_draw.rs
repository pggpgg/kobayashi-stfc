//! Picks the crews that a search tests.
//!
//! The officers of a profile form billions of crews, and a search tests a few thousand. Every seat
//! is drawn from its whole pool. When the pools are ranked for the fight, the officers at the front
//! are drawn most often, but everyone keeps a chance: the ranking judges officers one by one, and
//! many members of winning crews stand far behind its front.

use std::collections::HashSet;

use crate::combat::rng::Rng;
use crate::optimizer::constraints::CrewSearchConstraints;
use crate::optimizer::crew_generator::{CrewCandidate, OfficerPools, BRIDGE_SLOTS};
use crate::optimizer::officer_learning::LearnedChoice;
use crate::optimizer::random_stratified::{choose_distinct, NumberedOfficer, OfficerNumbers};

/// Steps of the golden ratio spread any number of crews evenly over the captains.
const CAPTAIN_STEP: f64 = 0.618_033_988_749_894_9;

/// Draws per wanted crew. Repeated crews and the rules of the request use some of them up.
const DRAWS_PER_CREW: usize = 32;

/// The officers for a fight, and how to pick crews from them.
pub(crate) struct CrewDraw<'a> {
    pub pools: &'a OfficerPools,
    pub below_decks_slots: usize,
    /// Each pool starts with the officers that suit the fight best.
    pub ranked: bool,
    /// Rules of the request that every crew has to follow.
    pub constraints: Option<&'a CrewSearchConstraints>,
    /// Which officers of the below-decks pool did well in earlier searches of the fight.
    pub learned: Option<LearnedChoice>,
    pub seed: u64,
}

impl CrewDraw<'_> {
    /// `wanted` different crews, or all crews of the pools if there are fewer. With constraints it
    /// can miss some crews that follow them.
    pub(crate) fn crews(&self, wanted: usize) -> Vec<CrewCandidate> {
        let officers = NumberedPools::new(self.pools);
        let mut found = Found {
            draw: self,
            wanted,
            seen: HashSet::new(),
            crews: Vec::new(),
        };
        // If all crews fit, draws would only repeat them.
        if officers.count(self.below_decks_slots, wanted.saturating_add(1)) > wanted {
            self.draw_crews(&officers, &mut found);
        }
        // Add crews that the draws missed, or all crews of a small space. Fewer than `wanted` are
        // known by now, so among twice as many there are enough new ones.
        let mut visits = 0..wanted.saturating_mul(2);
        officers.for_each_crew(self.below_decks_slots, |captain, bridge, below_decks| {
            if found.is_full() || visits.next().is_none() {
                return false;
            }
            found.add(captain, bridge, below_decks);
            true
        });
        found.crews
    }

    fn draw_crews(&self, officers: &NumberedPools<'_>, found: &mut Found<'_>) {
        let NumberedPools {
            captains,
            bridge,
            below_decks,
        } = officers;
        let mut rng = Rng::new(self.seed);
        let first_captain = uniform(&mut rng);
        let mut used = Vec::new();
        for draw in 0..found.wanted.saturating_mul(DRAWS_PER_CREW) {
            if found.is_full() {
                return;
            }
            let captain = self.place(
                (first_captain + draw as f64 * CAPTAIN_STEP).fract(),
                captains.len(),
            );
            used.clear();
            used.push(captains[captain].1);
            let Some(bridge_places) = choose_places(bridge, BRIDGE_SLOTS, &mut used, || {
                self.place(uniform(&mut rng), bridge.len())
            }) else {
                continue;
            };
            let learned = self
                .learned
                .as_ref()
                .filter(|learned| learned.applies(uniform(&mut rng)));
            let Some(below_decks_places) =
                choose_places(below_decks, self.below_decks_slots, &mut used, || {
                    let u = uniform(&mut rng);
                    learned.map_or_else(
                        || self.place(u, below_decks.len()),
                        |learned| learned.place(u),
                    )
                })
            else {
                continue;
            };
            found.add(captain, &bridge_places, &below_decks_places);
        }
    }

    /// The place that `u`, a uniform number below 1, picks in a pool of `len` officers.
    ///
    /// The fourth power sends half of the draws to the first sixteenth of a ranked pool and leaves
    /// the last officer a quarter of an even share. In 22 PvE fights the third and the fifth power
    /// led to equally strong crews, the second power and an even draw to weaker ones.
    fn place(&self, u: f64, len: usize) -> usize {
        let share = if self.ranked { u * u * u * u } else { u };
        ((share * len as f64) as usize).min(len - 1)
    }
}

/// How many crews [`CrewDraw::crews`] finds without constraints when it wants `limit` of them.
pub(crate) fn count_crews(pools: &OfficerPools, below_decks_slots: usize, limit: usize) -> usize {
    NumberedPools::new(pools).count(below_decks_slots, limit)
}

fn uniform(rng: &mut Rng) -> f64 {
    const BITS: u32 = f64::MANTISSA_DIGITS;
    (rng.next_u64() >> (u64::BITS - BITS)) as f64 / (1_u64 << BITS) as f64
}

/// Places of `seats` officers who are not `used` yet, in pool order.
fn choose_places(
    pool: &[NumberedOfficer<'_>],
    seats: usize,
    used: &mut Vec<usize>,
    mut random_place: impl FnMut() -> usize,
) -> Option<Vec<usize>> {
    let mut places = (0..seats)
        .map(|_| choose_distinct(pool, used, &mut random_place))
        .collect::<Option<Vec<_>>>()?;
    places.sort_unstable();
    Some(places)
}

/// The crews found so far.
struct Found<'a> {
    draw: &'a CrewDraw<'a>,
    wanted: usize,
    /// Places of each crew's officers in their pools, also of crews that break a rule.
    seen: HashSet<Vec<usize>>,
    crews: Vec<CrewCandidate>,
}

impl Found<'_> {
    fn is_full(&self) -> bool {
        self.crews.len() >= self.wanted
    }

    /// Keep the crew if it is new and follows the rules.
    fn add(&mut self, captain: usize, bridge: &[usize], below_decks: &[usize]) {
        if !self.seen.insert([&[captain], bridge, below_decks].concat()) {
            return;
        }
        let pools = self.draw.pools;
        let names = |pool: &[String], places: &[usize]| {
            places.iter().map(|&place| pool[place].clone()).collect()
        };
        let crew = CrewCandidate {
            captain: pools.captains[captain].clone(),
            bridge: names(&pools.bridge, bridge),
            below_decks: names(&pools.below_decks, below_decks),
        };
        if self.draw.constraints.is_none_or(|c| c.satisfies(&crew)) {
            self.crews.push(crew);
        }
    }
}

struct NumberedPools<'a> {
    captains: Vec<NumberedOfficer<'a>>,
    bridge: Vec<NumberedOfficer<'a>>,
    below_decks: Vec<NumberedOfficer<'a>>,
}

impl<'a> NumberedPools<'a> {
    fn new(pools: &'a OfficerPools) -> Self {
        let mut numbers = OfficerNumbers::default();
        Self {
            captains: numbers.number(&pools.captains),
            bridge: numbers.number(&pools.bridge),
            below_decks: numbers.number(&pools.below_decks),
        }
    }

    /// Number of crews, but at most `limit`.
    fn count(&self, below_decks_slots: usize, limit: usize) -> usize {
        let mut count = 0;
        self.for_each_crew(below_decks_slots, |_, _, _| {
            let more = count < limit;
            count += usize::from(more);
            more
        });
        count
    }

    /// Visit the crews one after the other, as places in the pools, until `visit` returns false.
    fn for_each_crew(
        &self,
        below_decks_slots: usize,
        mut visit: impl FnMut(usize, &[usize], &[usize]) -> bool,
    ) {
        for (captain, (_, captain_number)) in self.captains.iter().enumerate() {
            for (first, (_, first_number)) in self.bridge.iter().enumerate() {
                for (second, (_, second_number)) in self.bridge.iter().enumerate().skip(first + 1) {
                    if captain_number == first_number
                        || captain_number == second_number
                        || first_number == second_number
                    {
                        continue;
                    }
                    let free: Vec<usize> = (0..self.below_decks.len())
                        .filter(|&place| {
                            ![captain_number, first_number, second_number]
                                .contains(&&self.below_decks[place].1)
                        })
                        .collect();
                    let all_visited = for_each_choice(&free, below_decks_slots, |below_decks| {
                        visit(captain, &[first, second], below_decks)
                    });
                    if !all_visited {
                        return;
                    }
                }
            }
        }
    }
}

/// Visit every choice of `seats` elements of `from`, each in the order of `from`, until `visit`
/// returns false. Returns whether all of them were visited.
fn for_each_choice(from: &[usize], seats: usize, mut visit: impl FnMut(&[usize]) -> bool) -> bool {
    fn fill_seats(
        from: &[usize],
        seats: usize,
        chosen: &mut Vec<usize>,
        visit: &mut impl FnMut(&[usize]) -> bool,
    ) -> bool {
        if seats == 0 {
            return visit(chosen);
        }
        // Leave enough elements for the seats after this one.
        (0..(from.len() + 1).saturating_sub(seats)).all(|index| {
            chosen.push(from[index]);
            let all_visited = fill_seats(&from[index + 1..], seats - 1, chosen, visit);
            chosen.pop();
            all_visited
        })
    }
    fill_seats(from, seats, &mut Vec::with_capacity(seats), &mut visit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::optimizer::monte_carlo::crew_candidate_stable_hash;
    use crate::optimizer::officer_learning::OfficerPerformanceScores;
    use crate::optimizer::ranking::rank_results_by_expected_damage;

    fn pools(captains: usize, bridge: usize, below_decks: usize) -> OfficerPools {
        let names = |seat: &str, count| (0..count).map(|i| format!("{seat}{i}")).collect();
        OfficerPools {
            captains: names("captain", captains),
            bridge: names("bridge", bridge),
            below_decks: names("below", below_decks),
        }
    }

    fn draw(pools: &OfficerPools, below_decks_slots: usize) -> CrewDraw<'_> {
        CrewDraw {
            pools,
            below_decks_slots,
            ranked: true,
            constraints: None,
            learned: None,
            seed: 7,
        }
    }

    fn officers(crew: &CrewCandidate) -> Vec<&str> {
        [&crew.captain]
            .into_iter()
            .chain(&crew.bridge)
            .chain(&crew.below_decks)
            .map(String::as_str)
            .collect()
    }

    fn crews_with(crews: &[CrewCandidate], officer: &str) -> usize {
        crews
            .iter()
            .filter(|crew| officers(crew).contains(&officer))
            .count()
    }

    fn different(crews: &[CrewCandidate]) -> usize {
        let hashes: HashSet<u64> = crews.iter().map(crew_candidate_stable_hash).collect();
        hashes.len()
    }

    #[test]
    fn everyone_gets_a_seat_and_the_best_officers_get_it_most_often() {
        let pools = pools(64, 128, 24);
        let crews = draw(&pools, 4).crews(4_096);
        assert_eq!(crews.len(), 4_096);

        for pool in [&pools.captains, &pools.bridge, &pools.below_decks] {
            let seated: Vec<usize> = pool.iter().map(|name| crews_with(&crews, name)).collect();
            assert!(seated.iter().all(|&crews| crews > 0), "{seated:?}");
            let (front, back) = seated.split_at(pool.len() / 2);
            assert!(
                front.iter().sum::<usize>() > 2 * back.iter().sum::<usize>(),
                "{seated:?}"
            );
        }
        let first_sixteenth: usize = pools.captains[..4]
            .iter()
            .map(|name| crews_with(&crews, name))
            .sum();
        assert!(first_sixteenth.abs_diff(2_048) < 100, "{first_sixteenth}");
    }

    #[test]
    fn unranked_officers_are_equally_likely() {
        let pools = pools(8, 20, 12);
        let crews = CrewDraw {
            ranked: false,
            ..draw(&pools, 3)
        }
        .crews(800);
        for name in &pools.captains {
            let seated = crews_with(&crews, name);
            assert!(seated.abs_diff(100) < 10, "{name}: {seated}");
        }
    }

    #[test]
    fn a_few_crews_have_different_captains() {
        let pools = pools(64, 128, 24);
        let crews = draw(&pools, 4).crews(32);
        let captains: HashSet<&str> = crews.iter().map(|crew| crew.captain.as_str()).collect();
        assert!(captains.len() >= 16, "{captains:?}");
    }

    #[test]
    fn crews_are_different_and_seat_nobody_twice() {
        // Every officer can take every seat.
        let all: Vec<String> = (0..14).map(|i| format!("officer{i}")).collect();
        let pools = OfficerPools {
            captains: all.clone(),
            bridge: all.clone(),
            below_decks: all,
        };
        let crews = draw(&pools, 3).crews(2_000);
        assert_eq!((crews.len(), different(&crews)), (2_000, 2_000));
        for crew in &crews {
            assert_eq!((crew.bridge.len(), crew.below_decks.len()), (2, 3));
            let names: HashSet<&str> = officers(crew).into_iter().collect();
            assert_eq!(names.len(), 6, "{crew:?}");
        }
    }

    #[test]
    fn the_seed_decides_the_crews() {
        let pools = pools(20, 30, 15);
        let crews = draw(&pools, 3).crews(50);
        assert_eq!(crews, draw(&pools, 3).crews(50));
        let other = CrewDraw {
            seed: 8,
            ..draw(&pools, 3)
        };
        assert_ne!(crews, other.crews(50));
    }

    #[test]
    fn finds_as_many_crews_as_wanted_or_all_there_are() {
        // 3 captains, 6 bridge pairs and 10 groups below decks.
        let pools = pools(3, 4, 5);
        for wanted in [0, 1, 17, 128, 179, 180, 181, 720] {
            let crews = draw(&pools, 3).crews(wanted);
            let expected = wanted.min(180);
            assert_eq!((crews.len(), different(&crews)), (expected, expected));
            assert_eq!(count_crews(&pools, 3, wanted), expected);
        }
    }

    #[test]
    fn needs_enough_officers_for_every_seat() {
        assert_eq!(draw(&pools(2, 2, 0), 0).crews(10).len(), 2);
        assert!(draw(&pools(2, 2, 2), 3).crews(10).is_empty());
        assert!(draw(&pools(2, 1, 5), 3).crews(10).is_empty());
        assert!(draw(&pools(0, 5, 5), 3).crews(10).is_empty());
    }

    #[test]
    fn counting_stops_at_the_limit() {
        // There are far too many crews to count them all.
        assert_eq!(count_crews(&pools(300, 300, 300), 7, 1_000), 1_000);
    }

    #[test]
    fn all_crews_follow_the_rules() {
        let pools = pools(20, 40, 15);
        let constraints = CrewSearchConstraints {
            bridge_must_include: vec!["bridge0".into()],
            exclude: vec!["below1".into()],
            ..Default::default()
        };
        let crews = CrewDraw {
            constraints: Some(&constraints),
            ..draw(&pools, 3)
        }
        .crews(500);
        assert_eq!(crews.len(), 500);
        assert_eq!(crews_with(&crews, "bridge0"), 500);
        assert_eq!(crews_with(&crews, "below1"), 0);
    }

    #[test]
    fn officers_who_did_well_before_get_most_seats() {
        let pools = pools(20, 40, 15);
        let strong = CrewCandidate {
            captain: "captain3".into(),
            bridge: vec!["bridge4".into(), "bridge5".into()],
            below_decks: vec!["below12".into(), "below13".into(), "below14".into()],
        };
        let mut scores = OfficerPerformanceScores::new();
        scores.update_from_results(
            &rank_results_by_expected_damage(vec![(strong, 1.0)]),
            "hostile",
            "ship",
        );
        let crews = CrewDraw {
            learned: scores.choice(&pools.below_decks, "hostile", "ship"),
            ..draw(&pools, 3)
        }
        .crews(1_000);
        assert_eq!(crews.len(), 1_000);
        let (others, strong) = pools.below_decks.split_at(12);
        for name in strong {
            let seated = crews_with(&crews, name);
            assert!(seated > 650, "{name}: {seated}");
        }
        assert!(others.iter().all(|name| crews_with(&crews, name) > 0));
    }
}
