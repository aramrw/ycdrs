use crate::{DictGroup, FastHashMap, FastHashSet};
use rapidhash::{HashMapExt as _, HashSetExt as _};

/// A top-level slot in the Dictionaries grid: either an ungrouped dictionary card
/// or a visual group (rendered as a compact folder card when folded or an inline
/// section when unfolded).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TopSlot {
    Single(String),
    Group(String),
}

/// Which side of a target card/row a dragged item should be inserted onto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InsertSide {
    Before,
    After,
}

/// Drag payload for top-level dictionary cards and group cards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TopLevelDrag {
    Dict {
        title: String,
    },
    Group {
        id: String,
        name: String,
        count: usize,
    },
}

/// Drag payload for reordering member rows vertically inside the Group Modal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModalDictDrag {
    pub group_id: String,
    pub title: String,
}

/// Returns the ID of the group containing `title`, if any.
pub fn find_dict_group<'a>(groups: &'a [DictGroup], title: &str) -> Option<&'a str> {
    groups
        .iter()
        .find(|g| g.members.iter().any(|m| m == title))
        .map(|g| g.id.as_str())
}

/// Reconciles persisted `groups` against the authoritative flat dictionary order
/// `flat_order`, pruning uninstalled or duplicate members, sorting each group's
/// members to match `flat_order`, dropping empty groups, and returning the
/// resulting top-level slot sequence.
pub fn reconcile_groups(flat_order: &[String], groups: &mut Vec<DictGroup>) -> Vec<TopSlot> {
    let mut pos: FastHashMap<&str, usize> = FastHashMap::with_capacity(flat_order.len());
    for (idx, title) in flat_order.iter().enumerate() {
        pos.entry(title.as_str()).or_insert(idx);
    }

    let mut assigned: FastHashSet<String> = FastHashSet::new();
    let mut dict_to_group: FastHashMap<String, String> = FastHashMap::new();

    for group in groups.iter_mut() {
        group.members.retain(|m| {
            pos.contains_key(m.as_str()) && assigned.insert(m.clone())
        });
        group
            .members
            .sort_by_key(|m| pos.get(m.as_str()).copied().unwrap_or(usize::MAX));
        for member in &group.members {
            dict_to_group.insert(member.clone(), group.id.clone());
        }
    }

    groups.retain(|g| !g.members.is_empty());

    let mut slots = Vec::with_capacity(flat_order.len());
    let mut emitted_groups: FastHashSet<String> = FastHashSet::new();
    for title in flat_order {
        if let Some(gid) = dict_to_group.get(title) {
            if emitted_groups.insert(gid.clone()) {
                slots.push(TopSlot::Group(gid.clone()));
            }
        } else {
            slots.push(TopSlot::Single(title.clone()));
        }
    }
    slots
}

/// Flattens top-level slots and groups into the linear priority order passed to
/// `yomichan_rs`.
pub fn flatten_slots(slots: &[TopSlot], groups: &[DictGroup]) -> Vec<String> {
    let group_map: FastHashMap<&str, &DictGroup> =
        groups.iter().map(|g| (g.id.as_str(), g)).collect();
    let mut out = Vec::new();
    for slot in slots {
        match slot {
            TopSlot::Single(title) => out.push(title.clone()),
            TopSlot::Group(gid) => {
                if let Some(group) = group_map.get(gid.as_str()) {
                    out.extend(group.members.iter().cloned());
                }
            }
        }
    }
    out
}

fn detach_dict(slots: &mut Vec<TopSlot>, groups: &mut Vec<DictGroup>, title: &str) -> bool {
    if let Some(slot_idx) = slots
        .iter()
        .position(|s| matches!(s, TopSlot::Single(t) if t == title))
    {
        slots.remove(slot_idx);
        return true;
    }

    let mut emptied_group_id: Option<String> = None;
    let mut removed = false;
    for group in groups.iter_mut() {
        if let Some(pos) = group.members.iter().position(|m| m == title) {
            group.members.remove(pos);
            removed = true;
            if group.members.is_empty() {
                emptied_group_id = Some(group.id.clone());
            }
            break;
        }
    }

    if let Some(gid) = emptied_group_id {
        groups.retain(|g| g.id != gid);
        slots.retain(|s| !matches!(s, TopSlot::Group(id) if id == &gid));
    }

    removed
}

fn insert_slot_relative(
    slots: &mut Vec<TopSlot>,
    item: TopSlot,
    target: &TopSlot,
    side: InsertSide,
) -> bool {
    let Some(target_idx) = slots.iter().position(|s| s == target) else {
        return false;
    };
    let insert_idx = match side {
        InsertSide::Before => target_idx,
        InsertSide::After => target_idx + 1,
    };
    slots.insert(insert_idx, item);
    true
}

/// Reorders a top-level dictionary or group card before/after `target`.
///
/// If a dictionary currently inside an unfolded group is dragged onto a top-level
/// target, it is detached from that group and placed at the target position.
pub fn reorder_top_item(
    slots: &mut Vec<TopSlot>,
    groups: &mut Vec<DictGroup>,
    dragged: &TopLevelDrag,
    target: &TopSlot,
    side: InsertSide,
) -> bool {
    match dragged {
        TopLevelDrag::Dict { title } => {
            if matches!(target, TopSlot::Single(t) if t == title) {
                return false;
            }
            if let TopSlot::Group(gid) = target {
                if let Some(g) = groups.iter().find(|g| g.id == *gid) {
                    if g.members.len() == 1 && g.members[0] == *title {
                        return false;
                    }
                }
            }
            if !slots.iter().any(|s| s == target) {
                return false;
            }
            if !detach_dict(slots, groups, title) {
                return false;
            }
            insert_slot_relative(slots, TopSlot::Single(title.clone()), target, side)
        }
        TopLevelDrag::Group { id, .. } => {
            if matches!(target, TopSlot::Group(gid) if gid == id) {
                return false;
            }
            let Some(old_idx) = slots
                .iter()
                .position(|s| matches!(s, TopSlot::Group(gid) if gid == id))
            else {
                return false;
            };
            if !slots.iter().any(|s| s == target) {
                return false;
            }
            let removed = slots.remove(old_idx);
            if !insert_slot_relative(slots, removed, target, side) {
                slots.insert(old_idx.min(slots.len()), TopSlot::Group(id.clone()));
                return false;
            }
            true
        }
    }
}

fn next_group_name_and_id(groups: &[DictGroup]) -> (String, String) {
    let mut n = 1usize;
    let name = loop {
        let candidate = format!("Group {n}");
        if !groups.iter().any(|g| g.name == candidate) {
            break candidate;
        }
        n += 1;
    };

    let mut id_num = n;
    let id = loop {
        let candidate = format!("group-{id_num}");
        if !groups.iter().any(|g| g.id == candidate) {
            break candidate;
        }
        id_num += 1;
    };

    (id, name)
}

/// Creates a new folded group containing `[target_dict, dragged_dict]` at
/// `target_dict`'s top-level position, returning the new group's ID.
pub fn create_group_from_pair(
    slots: &mut Vec<TopSlot>,
    groups: &mut Vec<DictGroup>,
    target_dict: &str,
    dragged_dict: &str,
) -> Option<String> {
    if target_dict == dragged_dict {
        return None;
    }
    if !slots
        .iter()
        .any(|s| matches!(s, TopSlot::Single(t) if t == target_dict))
    {
        return None;
    }

    if !detach_dict(slots, groups, dragged_dict) {
        return None;
    }

    let target_idx = slots
        .iter()
        .position(|s| matches!(s, TopSlot::Single(t) if t == target_dict))?;

    let (id, name) = next_group_name_and_id(groups);
    let new_group = DictGroup {
        id: id.clone(),
        name,
        members: vec![target_dict.to_string(), dragged_dict.to_string()],
        collapsed: true,
    };

    slots[target_idx] = TopSlot::Group(id.clone());
    groups.push(new_group);
    Some(id)
}

/// Moves `dragged_dict` into an existing `group_id` (detaching it from its prior
/// slot or group).
pub fn add_dict_to_group(
    slots: &mut Vec<TopSlot>,
    groups: &mut Vec<DictGroup>,
    group_id: &str,
    dragged_dict: &str,
) -> bool {
    let Some(target_group) = groups.iter().find(|g| g.id == group_id) else {
        return false;
    };
    if target_group.members.iter().any(|m| m == dragged_dict) {
        return false;
    }

    if !detach_dict(slots, groups, dragged_dict) {
        return false;
    }

    if let Some(group) = groups.iter_mut().find(|g| g.id == group_id) {
        group.members.push(dragged_dict.to_string());
        true
    } else {
        false
    }
}

/// Reorders `dragged_dict` before/after `target_dict` inside `group_id`.
pub fn reorder_within_group(
    groups: &mut [DictGroup],
    group_id: &str,
    dragged_dict: &str,
    target_dict: &str,
    side: InsertSide,
) -> bool {
    if dragged_dict == target_dict {
        return false;
    }
    let Some(group) = groups.iter_mut().find(|g| g.id == group_id) else {
        return false;
    };
    let Some(old_idx) = group.members.iter().position(|m| m == dragged_dict) else {
        return false;
    };
    if !group.members.iter().any(|m| m == target_dict) {
        return false;
    }
    let item = group.members.remove(old_idx);
    let Some(target_idx) = group.members.iter().position(|m| m == target_dict) else {
        group.members.insert(old_idx.min(group.members.len()), item);
        return false;
    };
    let insert_idx = match side {
        InsertSide::Before => target_idx,
        InsertSide::After => target_idx + 1,
    };
    group.members.insert(insert_idx, item);
    true
}

/// Pops `dict_title` out of `group_id` into a top-level `TopSlot::Single`
/// right after the group (or replacing the group slot if it was the last member).
pub fn remove_dict_from_group(
    slots: &mut Vec<TopSlot>,
    groups: &mut Vec<DictGroup>,
    group_id: &str,
    dict_title: &str,
) -> bool {
    let Some(group_idx) = groups.iter().position(|g| g.id == group_id) else {
        return false;
    };
    let Some(member_idx) = groups[group_idx]
        .members
        .iter()
        .position(|m| m == dict_title)
    else {
        return false;
    };

    groups[group_idx].members.remove(member_idx);
    let group_empty = groups[group_idx].members.is_empty();
    if group_empty {
        groups.remove(group_idx);
    }

    if let Some(slot_idx) = slots
        .iter()
        .position(|s| matches!(s, TopSlot::Group(id) if id == group_id))
    {
        if group_empty {
            slots[slot_idx] = TopSlot::Single(dict_title.to_string());
        } else {
            slots.insert(slot_idx + 1, TopSlot::Single(dict_title.to_string()));
        }
    } else {
        slots.push(TopSlot::Single(dict_title.to_string()));
    }

    true
}

/// Dissolves `group_id`, splicing its members back as top-level `TopSlot::Single`
/// entries in the exact same position and relative order.
pub fn ungroup(slots: &mut Vec<TopSlot>, groups: &mut Vec<DictGroup>, group_id: &str) -> bool {
    let Some(group_idx) = groups.iter().position(|g| g.id == group_id) else {
        return false;
    };
    let members = groups.remove(group_idx).members;
    let Some(slot_idx) = slots
        .iter()
        .position(|s| matches!(s, TopSlot::Group(id) if id == group_id))
    else {
        return true;
    };
    slots.splice(
        slot_idx..=slot_idx,
        members.into_iter().map(TopSlot::Single),
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    #[test]
    fn reconcile_prunes_dedups_sorts_and_builds_slots() {
        let flat = s(&["A", "B", "C", "D", "E"]);
        let mut groups = vec![
            DictGroup {
                id: "g1".into(),
                name: "Group 1".into(),
                members: s(&["D", "Missing", "B"]),
                collapsed: true,
            },
            DictGroup {
                id: "g2".into(),
                name: "Group 2".into(),
                // "B" was already claimed by g1; "Gone" doesn't exist -> g2 becomes empty.
                members: s(&["B", "Gone"]),
                collapsed: false,
            },
        ];

        let slots = reconcile_groups(&flat, &mut groups);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].members, s(&["B", "D"]));
        assert_eq!(
            slots,
            vec![
                TopSlot::Single("A".into()),
                TopSlot::Group("g1".into()),
                TopSlot::Single("C".into()),
                TopSlot::Single("E".into()),
            ]
        );
        assert_eq!(flatten_slots(&slots, &groups), s(&["A", "B", "D", "C", "E"]));
    }

    #[test]
    fn create_add_reorder_pop_and_ungroup_preserve_invariants() {
        let flat = s(&["JMdict", "Jitendex", "Kanjidic", "Daijirin"]);
        let mut groups = Vec::new();
        let mut slots = reconcile_groups(&flat, &mut groups);

        // Dwell-drop "Jitendex" onto "JMdict" -> creates folded Group 1.
        let gid = create_group_from_pair(&mut slots, &mut groups, "JMdict", "Jitendex")
            .expect("group created");
        assert_eq!(groups.len(), 1);
        assert!(groups[0].collapsed);
        assert_eq!(groups[0].name, "Group 1");
        assert_eq!(groups[0].members, s(&["JMdict", "Jitendex"]));
        assert_eq!(
            slots,
            vec![
                TopSlot::Group(gid.clone()),
                TopSlot::Single("Kanjidic".into()),
                TopSlot::Single("Daijirin".into()),
            ]
        );

        // Drop "Daijirin" onto Group 1.
        assert!(add_dict_to_group(&mut slots, &mut groups, &gid, "Daijirin"));
        assert_eq!(groups[0].members, s(&["JMdict", "Jitendex", "Daijirin"]));
        assert_eq!(
            flatten_slots(&slots, &groups),
            s(&["JMdict", "Jitendex", "Daijirin", "Kanjidic"])
        );

        // Reorder inside group: move "Daijirin" before "JMdict".
        assert!(reorder_within_group(
            &mut groups,
            &gid,
            "Daijirin",
            "JMdict",
            InsertSide::Before
        ));
        assert_eq!(groups[0].members, s(&["Daijirin", "JMdict", "Jitendex"]));
        assert_eq!(
            flatten_slots(&slots, &groups),
            s(&["Daijirin", "JMdict", "Jitendex", "Kanjidic"])
        );

        // Reorder top-level group after "Kanjidic".
        assert!(reorder_top_item(
            &mut slots,
            &mut groups,
            &TopLevelDrag::Group {
                id: gid.clone(),
                name: "Group 1".into(),
                count: 3,
            },
            &TopSlot::Single("Kanjidic".into()),
            InsertSide::After
        ));
        assert_eq!(
            flatten_slots(&slots, &groups),
            s(&["Kanjidic", "Daijirin", "JMdict", "Jitendex"])
        );

        // Pop "JMdict" out of group.
        assert!(remove_dict_from_group(&mut slots, &mut groups, &gid, "JMdict"));
        assert_eq!(groups[0].members, s(&["Daijirin", "Jitendex"]));
        assert_eq!(
            flatten_slots(&slots, &groups),
            s(&["Kanjidic", "Daijirin", "Jitendex", "JMdict"])
        );

        // Ungroup remaining members.
        assert!(ungroup(&mut slots, &mut groups, &gid));
        assert!(groups.is_empty());
        assert_eq!(
            flatten_slots(&slots, &groups),
            s(&["Kanjidic", "Daijirin", "Jitendex", "JMdict"])
        );
    }

    #[test]
    fn dragging_last_member_out_of_group_removes_empty_group() {
        let flat = s(&["A", "B", "C"]);
        let mut groups = vec![DictGroup {
            id: "g1".into(),
            name: "Group 1".into(),
            members: s(&["A", "B"]),
            collapsed: false,
        }];
        let mut slots = reconcile_groups(&flat, &mut groups);

        // Drag "A" after "C"
        assert!(reorder_top_item(
            &mut slots,
            &mut groups,
            &TopLevelDrag::Dict { title: "A".into() },
            &TopSlot::Single("C".into()),
            InsertSide::After
        ));
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].members, s(&["B"]));

        // Drag "B" before "C" -> group becomes empty and disappears
        assert!(reorder_top_item(
            &mut slots,
            &mut groups,
            &TopLevelDrag::Dict { title: "B".into() },
            &TopSlot::Single("C".into()),
            InsertSide::Before
        ));
        assert!(groups.is_empty());
        assert_eq!(flatten_slots(&slots, &groups), s(&["B", "C", "A"]));
    }
}
