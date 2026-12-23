use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use bevy_ecs::archetype::ArchetypeId;
use bevy_ecs::change_detection::Tick;
use bevy_ecs::prelude::*;
use fuzzy_matcher::FuzzyMatcher;
use fuzzy_matcher::skim::SkimMatcherV2;

use crate::utils::guess_entity_name::guess_entity_name;

/// How many search terms are cached at the same time, e.g. for multiple open inspectors
const MAX_SEARCHES: usize = 4;

/// Remembers which entity names match the most recently used search terms.
#[derive(Resource, Clone, Default)]
pub(super) struct NameMatchCache(Arc<Mutex<Vec<Search>>>);

struct Search {
    word: String,
    is_fuzzy: bool,
    entries: HashMap<Entity, Entry>,
}

struct Entry {
    validity: Validity,
    matches: bool,
}

/// Everything that the result of [`guess_entity_name`] depends on for a given entity
#[derive(PartialEq, Clone, Copy)]
struct Validity {
    archetype: ArchetypeId,
    name_changed: Option<Tick>,
}

impl NameMatchCache {
    /// Calls `f` with a function that returns whether the name of an entity matches the search term
    pub(super) fn with_search<R>(
        &self,
        world: &World,
        word: &str,
        is_fuzzy: bool,
        f: impl FnOnce(&mut dyn FnMut(Entity) -> bool) -> R,
    ) -> R {
        let mut searches = self.0.lock().unwrap_or_else(|e| e.into_inner());

        // most recently used first
        match searches
            .iter()
            .position(|search| search.word == word && search.is_fuzzy == is_fuzzy)
        {
            Some(index) => searches[..=index].rotate_right(1),
            None => {
                searches.truncate(MAX_SEARCHES - 1);
                searches.insert(
                    0,
                    Search {
                        word: word.to_owned(),
                        is_fuzzy,
                        entries: HashMap::new(),
                    },
                );
            }
        }
        let entries = &mut searches[0].entries;

        // don't accumulate despawned entities
        if entries.len() > 2 * world.entities().count_spawned() as usize {
            entries.retain(|&entity, _| world.get_entity(entity).is_ok());
        }

        let mut matcher = NameMatcher::new(word, is_fuzzy);
        f(&mut |entity| {
            let Ok(entity_ref) = world.get_entity(entity) else {
                return matcher.matches(world, entity);
            };
            let validity = Validity {
                archetype: entity_ref.archetype().id(),
                name_changed: entity_ref
                    .get_change_ticks::<Name>()
                    .map(|ticks| ticks.changed),
            };
            if let Some(entry) = entries.get(&entity)
                && entry.validity == validity
            {
                return entry.matches;
            }

            let matches = matcher.matches(world, entity);
            // A name changed during the current tick could change again without us noticing
            if validity.name_changed != Some(world.read_change_tick()) {
                entries.insert(entity, Entry { validity, matches });
            }
            matches
        })
    }
}

pub(super) struct NameMatcher<'a> {
    word: &'a str,
    is_fuzzy: bool,
    /// created on first use, since it isn't needed if everything is cached
    fuzzy: Option<SkimMatcherV2>,
}

impl<'a> NameMatcher<'a> {
    pub(super) fn new(word: &'a str, is_fuzzy: bool) -> Self {
        NameMatcher {
            word,
            is_fuzzy,
            fuzzy: None,
        }
    }

    pub(super) fn matches(&mut self, world: &World, entity: Entity) -> bool {
        if self.word.is_empty() {
            return true;
        }
        let name = guess_entity_name(world, entity);
        if self.is_fuzzy {
            let matcher = self.fuzzy.get_or_insert_default();
            matcher.fuzzy_match(&name, self.word).is_some()
        } else {
            name.to_lowercase().contains(self.word)
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::bevy_inspector::{EntityFilter, Filter};
    use bevy_ecs::prelude::*;

    #[derive(Component)]
    struct Marker;

    fn filtered(world: &mut World, word: &str, is_fuzzy: bool, entities: &[Entity]) -> Vec<Entity> {
        world.increment_change_tick();
        let mut filter: Filter = Filter::no_observers();
        filter.word = word.into();
        filter.is_fuzzy = is_fuzzy;

        let mut result = entities.to_vec();
        filter.filter_entities(world, &mut result);

        // always the same as without a cache
        let mut uncached = entities.to_vec();
        uncached.retain(|&entity| filter.filter_entity(world, entity));
        assert_eq!(result, uncached);

        world.increment_change_tick();
        result
    }

    #[test]
    fn cached_results_follow_world_changes() {
        for is_fuzzy in [false, true] {
            let mut world = World::new();
            let world = &mut world;
            let player = world.spawn(Name::new("Player")).id();
            let tree = world.spawn(Name::new("Tree")).id();
            let unnamed = world.spawn(Marker).id();
            let all = [player, tree, unnamed];

            for _ in 0..2 {
                assert_eq!(filtered(world, "player", is_fuzzy, &all), [player]);
                assert_eq!(filtered(world, "tree", is_fuzzy, &all), [tree]);
            }

            // renamed
            world.get_mut::<Name>(tree).unwrap().set("Other player");
            assert_eq!(filtered(world, "player", is_fuzzy, &all), [player, tree]);
            assert_eq!(filtered(world, "tree", is_fuzzy, &all), []);

            // name added and removed
            world.entity_mut(unnamed).insert(Name::new("Tree"));
            world.entity_mut(player).remove::<Name>();
            assert_eq!(filtered(world, "player", is_fuzzy, &all), [tree]);
            assert_eq!(filtered(world, "tree", is_fuzzy, &all), [unnamed]);

            // matching child added to and removed from a parent
            let child = world.spawn((Name::new("Tree"), ChildOf(player))).id();
            assert_eq!(filtered(world, "tree", is_fuzzy, &all), [player, unnamed]);
            world.despawn(child);
            assert_eq!(filtered(world, "tree", is_fuzzy, &all), [unnamed]);

            // despawned
            world.despawn(unnamed);
            assert_eq!(filtered(world, "tree", is_fuzzy, &all), []);
        }
    }

    #[test]
    fn hides_observers_without_search_word() {
        let mut world = World::new();
        let entity = world.spawn(Marker).id();
        let observer = world.add_observer(|_: On<Add<Marker>>| {}).id();
        assert_eq!(
            filtered(&mut world, "", true, &[entity, observer]),
            [entity]
        );
    }
}
