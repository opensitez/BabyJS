mod data;

pub(super) fn fold(point: u32) -> u32 {
    if point < 0x80 {
        return u32::from((point as u8).to_ascii_lowercase());
    }
    data::FOLD
        .binary_search_by_key(&point, |&(input, _)| input)
        .map_or(point, |index| data::FOLD[index].1)
}

pub(super) fn any_equivalent(point: u32, mut accepts: impl FnMut(u32) -> bool) -> bool {
    if accepts(point) {
        return true;
    }
    let canonical = fold(point);
    if point != canonical && accepts(canonical) {
        return true;
    }
    let first = data::EQUIVALENT.partition_point(|&(target, _)| target < canonical);
    data::EQUIVALENT[first..]
        .iter()
        .take_while(|&&(target, _)| target == canonical)
        .any(|&(_, input)| input != point && accepts(input))
}
