//! Optional aggregate bounds for routing table/view names retained per refresh.
use std::collections::{HashMap, HashSet};

pub(super) struct NameBudget {
    limits: Option<(usize, usize)>,
    names: HashMap<String, HashSet<String>>,
    count: usize,
    bytes: usize,
}
impl NameBudget {
    pub(super) fn new(limits: Option<(usize, usize)>) -> Self {
        Self {
            limits,
            names: HashMap::new(),
            count: 0,
            bytes: 0,
        }
    }
    /// Check before inserting the decoded row into a retained metadata map.
    /// Count distinct keyspace/name identities across partitioners, tables and
    /// views; charge bytes conservatively for every stage and budget index.
    pub(super) fn retain(
        &mut self,
        keyspace: &str,
        name: &str,
        extra_bytes: usize,
    ) -> Result<(), ()> {
        let Some((max_names, max_bytes)) = self.limits else {
            return Ok(());
        };
        let fresh = !self
            .names
            .get(keyspace)
            .is_some_and(|names| names.contains(name));
        let count = self.count.saturating_add(usize::from(fresh));
        let bytes = self
            .bytes
            .saturating_add(keyspace.len().saturating_add(name.len()).saturating_mul(2))
            .saturating_add(extra_bytes)
            .saturating_add(512);
        if count > max_names || bytes > max_bytes {
            return Err(());
        }
        if fresh {
            self.names
                .entry(keyspace.into())
                .or_default()
                .insert(name.into());
        }
        self.count = count;
        self.bytes = bytes;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_stages_count_unique_tables_but_charge_each_retained_map() {
        let mut budget = NameBudget::new(Some((2, 4096)));
        budget.retain("ks", "table", 10).unwrap();
        budget.retain("ks", "table", 0).unwrap();
        budget.retain("ks", "view", 5).unwrap();
        assert_eq!(budget.count, 2);
        let before = (budget.count, budget.bytes, budget.names.len());
        assert!(budget.retain("ks", "another", 0).is_err());
        assert_eq!((budget.count, budget.bytes, budget.names.len()), before);
        assert!(budget.retain("ks", "table", 4096).is_err());
        assert_eq!((budget.count, budget.bytes, budget.names.len()), before);
    }
    #[test]
    fn default_retains_upstream_unlimited_behavior_without_a_budget_index() {
        let mut budget = NameBudget::new(None);
        budget.retain("ks", "table", usize::MAX).unwrap();
        assert!(budget.names.is_empty());
        assert_eq!(budget.bytes, 0);
    }
}
