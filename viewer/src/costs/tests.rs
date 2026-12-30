use super::*;

#[test]
fn groups_have_each_reason_once() {
    let mut grouped: Vec<_> = GROUPS.iter().flat_map(|group| group.reasons).collect();
    grouped.push(&Reason::Sleep);
    grouped.sort_by_key(|&&reason| reason as usize);
    assert_eq!(grouped, Reason::ALL.iter().collect::<Vec<_>>());
}

/// Long enough that points have been dropped, and with a way back over that.
#[test]
fn parts_add_up() {
    let mut record = Record::default();
    let mut costs = Costs::default();
    let reason = |cycle: u64| Reason::ALL[(cycle / 1000 % 29) as usize];
    let end = FIRST_WIDTH * MOST as u64 * 3 + 17;
    let mut kept = None;
    for cycle in 1..=end {
        costs.add(reason(cycle));
        costs.finished += cycle % 3 / 2;
        record.observe(cycle, &costs);
        if cycle == end / 5 {
            kept = Some((cycle, costs.clone()));
        }
    }
    let check = |record: &Record, now: u64, costs: &Costs| {
        for (from, to, most) in [(0, now, 100), (0, now, 1), (now / 3, now / 2, 40)] {
            let parts = record.parts(from, to, most, now, costs);
            assert!(parts[0].start <= from && parts.last().unwrap().end >= to);
            assert!(parts.len() as u64 <= most + 2);
            for (part, next) in parts.iter().zip(&parts[1..]) {
                assert_eq!(part.end, next.start);
            }
            for part in &parts {
                let mut there = Costs::default();
                for cycle in part.start + 1..=part.end {
                    there.add(reason(cycle));
                    there.finished += cycle % 3 / 2;
                }
                assert_eq!(part.costs, there);
            }
        }
    };
    check(&record, end, &costs);
    let (now, costs) = kept.unwrap();
    record.go_back(now);
    check(&record, now, &costs);
}
