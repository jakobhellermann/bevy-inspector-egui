use std::collections::{HashMap, HashSet};

use bevy_ecs::entity::Entity;
use egui::TextStyle;

/// Last known heights of rows which aren't just a collapsed header, including the item spacing below.
#[derive(Clone, Default)]
struct RowHeights(HashMap<Entity, f32>);

/// Calls `add_row` for all entities whose row intersects the visible part of the `ui`,
/// and reserves empty space for the others.
///
/// Rows are assumed to be as high as a collapsed [`egui::CollapsingHeader`] until they have been
/// visible once. After that, their last measured height is used.
///
/// `add_row` should add exactly one [`egui::CollapsingHeader`], so that automatic widget IDs don't
/// depend on the scroll position.
pub(super) fn show_visible_rows(
    ui: &mut egui::Ui,
    entities: &[Entity],
    mut add_row: impl FnMut(&mut egui::Ui, Entity),
) {
    // Heights can only be skipped over when laying out from top to bottom
    if ui.layout().main_dir() != egui::Direction::TopDown {
        for &entity in entities {
            add_row(ui, entity);
        }
        return;
    }

    let heights_id = ui.make_persistent_id("entity_row_heights");
    let mut heights = ui
        .data_mut(|data| data.remove_temp::<RowHeights>(heights_id))
        .unwrap_or_default()
        .0;

    let spacing = ui.spacing().item_spacing.y;
    let collapsed_height = collapsed_row_height(ui);
    // Render one more row on each side, so that keyboard navigation can move past the edge
    let visible = ui.clip_rect().y_range().expand(collapsed_height);

    let mut skipped_rows = 0;
    let mut skipped_height = 0.0;
    let mut known_heights = 0;

    for &entity in entities {
        let known_height = heights.get(&entity).copied();
        known_heights += known_height.is_some() as usize;
        let height = known_height.unwrap_or(collapsed_height);

        let top = ui.cursor().top() + skipped_height as f32;
        if top + height < visible.min || top > visible.max {
            skipped_rows += 1;
            skipped_height += height as f64;
            continue;
        }

        skip_rows(ui, &mut skipped_rows, &mut skipped_height, spacing);

        let top = ui.cursor().top();
        add_row(ui, entity);
        let height = ui.cursor().top() - top;

        // Far down in long lists, `f32` positions are only accurate to a fraction of a point
        if (height - collapsed_height).abs() > 0.25 {
            known_heights += known_height.is_none() as usize;
            heights.insert(entity, height);
        } else if heights.remove(&entity).is_some() {
            known_heights -= 1;
        }
    }
    skip_rows(ui, &mut skipped_rows, &mut skipped_height, spacing);

    // Forget entities which aren't in the list anymore
    if known_heights < heights.len() {
        let entities: HashSet<Entity> = entities.iter().copied().collect();
        heights.retain(|entity, _| entities.contains(entity));
    }

    if !heights.is_empty() {
        ui.data_mut(|data| data.insert_temp(heights_id, RowHeights(heights)));
    }
}

/// Height of a collapsed [`egui::CollapsingHeader`] with a single line of text, including the item spacing below
fn collapsed_row_height(ui: &egui::Ui) -> f32 {
    let spacing = ui.spacing();
    let text_height = ui.text_style_height(&TextStyle::Button) + 2.0 * spacing.button_padding.y;
    text_height.max(spacing.interact_size.y) + spacing.item_spacing.y
}

fn skip_rows(ui: &mut egui::Ui, rows: &mut usize, height: &mut f64, spacing: f32) {
    let rows = std::mem::take(rows);
    let height = std::mem::take(height) as f32;
    if rows == 0 {
        return;
    }
    // Every row uses up one automatic ID, and so does `allocate_space`
    ui.skip_ahead_auto_ids(rows - 1);
    ui.allocate_space(egui::vec2(0.0, (height - spacing).max(0.0)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_ecs::world::World;

    const ROWS: usize = 1000;

    struct Frame {
        rendered: Vec<usize>,
        content_height: f32,
        /// auto id after the list
        next_auto_id: egui::Id,
    }

    fn frame(ctx: &egui::Context, entities: &[Entity], offset: f32, open: &[usize]) -> Frame {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(300.0, 300.0),
            )),
            ..Default::default()
        };
        let mut result = None;
        let mut output = ctx.run_ui(input, |ui| {
            let mut rendered = Vec::new();
            let output = egui::ScrollArea::vertical()
                .vertical_scroll_offset(offset)
                .show(ui, |ui| {
                    show_visible_rows(ui, entities, |ui, entity| {
                        let index = entities.iter().position(|&e| e == entity).unwrap();
                        rendered.push(index);
                        egui::CollapsingHeader::new(format!("{index}"))
                            .id_salt(entity)
                            .open(Some(open.contains(&index)))
                            .show(ui, |ui| ui.allocate_space(egui::vec2(10.0, 500.0)));
                    });
                    ui.next_auto_id()
                });
            result = Some(Frame {
                rendered,
                content_height: output.content_size.y,
                next_auto_id: output.inner,
            });
        });
        output.textures_delta.clear();
        result.unwrap()
    }

    fn setup() -> (egui::Context, Vec<Entity>) {
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        let mut world = World::new();
        let entities = (0..ROWS).map(|_| world.spawn_empty().id()).collect();
        (ctx, entities)
    }

    #[test]
    fn renders_only_visible_rows() {
        let (ctx, entities) = setup();
        frame(&ctx, &entities, 0.0, &[]);

        let top = frame(&ctx, &entities, 0.0, &[]);
        assert_eq!(top.rendered[0], 0);
        assert!(top.rendered.len() < 30, "{:?}", top.rendered);

        let middle = frame(&ctx, &entities, top.content_height / 2.0, &[]);
        assert!(middle.rendered.contains(&(ROWS / 2)));
        assert!(middle.rendered.len() < 30, "{:?}", middle.rendered);

        let bottom = frame(&ctx, &entities, top.content_height, &[]);
        assert_eq!(*bottom.rendered.last().unwrap(), ROWS - 1);

        for other in [middle, bottom] {
            assert!((other.content_height - top.content_height).abs() < 1.0);
            assert_eq!(other.next_auto_id, top.next_auto_id);
        }
    }

    #[test]
    fn collapsed_height_matches_egui() {
        let (ctx, entities) = setup();
        let few = &entities[..5];
        frame(&ctx, few, 0.0, &[]);
        // everything is visible, so this is the real height
        let real = frame(&ctx, few, 0.0, &[]);
        assert_eq!(real.rendered.len(), 5);
        let mut row_height = 0.0;
        let mut output = ctx.run_ui(Default::default(), |ui| {
            row_height = collapsed_row_height(ui) - ui.spacing().item_spacing.y;
            row_height += 4.0 * collapsed_row_height(ui);
        });
        output.textures_delta.clear();
        assert!(
            (real.content_height - row_height).abs() < 0.01,
            "{} != {row_height}",
            real.content_height
        );
    }

    #[test]
    fn remembers_height_of_open_rows() {
        let (ctx, entities) = setup();
        frame(&ctx, &entities, 0.0, &[]);
        let closed = frame(&ctx, &entities, 0.0, &[]);

        for _ in 0..3 {
            frame(&ctx, &entities, 0.0, &[2]);
        }
        let open = frame(&ctx, &entities, 0.0, &[2]);
        assert!(open.content_height > closed.content_height + 499.0);

        // scrolled into the body: the row stays, even though its header is out of view
        let inside = frame(&ctx, &entities, 200.0, &[2]);
        assert!(inside.rendered.contains(&2));

        // scrolled past the row
        let past = frame(&ctx, &entities, 3000.0, &[2]);
        assert!(!past.rendered.contains(&2));
        assert!((past.content_height - open.content_height).abs() < 1.0);

        // removed from the list
        let removed = frame(&ctx, &entities[3..], 3000.0, &[]);
        assert!(removed.content_height < closed.content_height);
    }
}
