//! Low-frequency task progress schedule shared by all execution adapters.
pub fn checkpoints(values:&[u64])->Vec<u64>{
    let mut points:Vec<_>=values.iter().copied().filter(|m|*m>0 && *m<=1440).collect();
    points.sort_unstable();
    points.dedup();
    points
}
/// Absolute minutes from task start; after the last checkpoint, at most hourly.
/// On wake after suspension, skip past thresholds rather than flooding the mailbox.
pub fn next_after(points:&[u64],elapsed:u64)->Option<u64>{
    if let Some(next)=points.iter().copied().find(|m|*m>elapsed){return Some(next);}
    let last=*points.last()?;
    let hours=elapsed.saturating_sub(last)/60+1;
    Some(last.saturating_add(hours.saturating_mul(60)))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn five_twenty_sixty_then_hourly() {
        let p=checkpoints(&[60,5,20,5,0]);
        assert_eq!(p,vec![5,20,60]);
        assert_eq!(next_after(&p,0),Some(5));
        assert_eq!(next_after(&p,5),Some(20));
        assert_eq!(next_after(&p,20),Some(60));
        assert_eq!(next_after(&p,60),Some(120));
        assert_eq!(next_after(&p,130),Some(180));
        assert_eq!(next_after(&[],0),None);
    }
}
