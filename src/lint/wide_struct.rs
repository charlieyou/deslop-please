//! `wide-struct`: a non-DTO struct with more fields than a reader can scan at
//! once. Structs deriving `Serialize` or `Deserialize` are exempt so wire/config
//! schemas stay flat; internal stateful bags want cohesive sub-structs.

use std::collections::{BTreeMap, HashSet};

use super::{
    Diagnostic, Lint, Picture, counted, full_name, in_scope, item_location, listed,
    without_generics,
};
use crate::graph::{Graph, ThingId};
use crate::model::{ItemId, ItemKind, Model, NodeId};

/// The most non-marker fields one non-serde struct may hold.
const MOST_FIELDS: usize = 15;

/// The most variants one enum may hold before it wants splitting.
const MOST_VARIANTS: usize = 25;

/// clap's derives of a command line's schema, which `clap-derives` spares.
const CLAP_DERIVES: [&str; 3] = ["Parser", "Args", "Subcommand"];

pub fn check(model: &Model, graph: &Graph, scope: Option<NodeId>) -> Vec<Diagnostic> {
    let mut diagnostics = check_structs(model, graph, scope);
    diagnostics.extend(check_enums(model, graph, scope));
    diagnostics
}

fn check_structs(model: &Model, graph: &Graph, scope: Option<NodeId>) -> Vec<Diagnostic> {
    let tree = &model.tree;
    let mut fields: BTreeMap<ThingId, Vec<ItemId>> = BTreeMap::new();
    for (index, item) in model.items.iter().enumerate() {
        let of_struct = item
            .parent
            .is_some_and(|parent| model.items[parent.index()].kind == ItemKind::Type);
        if item.kind == ItemKind::Field
            && of_struct
            && !item.holds_nothing
            && !model.in_tests(item)
            && !model.in_example(item.file)
            && let Some(thing) = graph.thing_of[index]
        {
            fields.entry(thing).or_default().push(ItemId::new(index));
        }
    }

    let policy = &model.settings.wide_struct;
    // The types with a method of their own that takes `self`.
    let working: HashSet<ItemId> = model
        .items
        .iter()
        .filter(|item| item.kind == ItemKind::Function && item.takes_self && !item.trait_impl)
        .filter_map(|item| item.parent)
        .collect();
    let most = policy.most_fields.unwrap_or(MOST_FIELDS);
    let mut diagnostics = Vec::new();
    for (thing, struct_fields) in fields {
        if struct_fields.len() <= most {
            continue;
        }
        let type_item = graph.things[thing.index()].item;
        let passive = policy.passive_records && !working.contains(&type_item);
        if model.is_serde(type_item)
            || (policy.clap_derives && model.derives(type_item, &CLAP_DERIVES))
            || (passive
                && policy
                    .most_passive_fields
                    .is_none_or(|most| struct_fields.len() <= most))
        {
            continue;
        }
        let home = graph.things[thing.index()].home;
        if !in_scope(tree, scope, home) {
            continue;
        }
        let key = full_name(model, graph, thing);
        let type_name = without_generics(&model.items[type_item.index()].name);
        let mut names: Vec<String> = struct_fields
            .iter()
            .map(|&f| {
                let n = &model.items[f.index()].name;
                n.rsplit("::").next().unwrap_or(n).to_owned()
            })
            .collect();
        names.sort();
        let mut notes = vec![format!("fields: {}", listed(&names))];
        if passive && let Some(most) = policy.most_passive_fields {
            notes.push(format!(
                "a passive record, but wider than {most}, which `most-passive-fields` allows"
            ));
        }
        diagnostics.push(Diagnostic {
            lint: Lint::Size(super::SizeLint::WideStruct),
            key,
            message: format!(
                "`{type_name}` is wide: it holds {}, more than {most}",
                counted(struct_fields.len(), "field")
            ),
            location: item_location(model, type_item),
            notes,
            picture: Picture::Bar {
                label: "fields".to_owned(),
                length: struct_fields.len(),
                most,
            },
        });
    }
    diagnostics
}

fn check_enums(model: &Model, graph: &Graph, scope: Option<NodeId>) -> Vec<Diagnostic> {
    let tree = &model.tree;
    let mut variants: BTreeMap<ThingId, Vec<ItemId>> = BTreeMap::new();
    for (index, item) in model.items.iter().enumerate() {
        let of_enum = item
            .parent
            .is_some_and(|parent| model.items[parent.index()].kind == ItemKind::Type);
        if item.kind == ItemKind::Variant
            && of_enum
            && !model.in_tests(item)
            && let Some(thing) = graph.thing_of[index]
        {
            variants.entry(thing).or_default().push(ItemId::new(index));
        }
    }

    let policy = &model.settings.wide_enum;
    let most = policy.most_variants.unwrap_or(MOST_VARIANTS);
    let mut diagnostics = Vec::new();
    for (thing, enum_variants) in variants {
        if enum_variants.len() <= most {
            continue;
        }
        let home = graph.things[thing.index()].home;
        if !in_scope(tree, scope, home) {
            continue;
        }
        let type_item = graph.things[thing.index()].item;
        if policy.clap_derives && model.derives(type_item, &CLAP_DERIVES) {
            continue;
        }
        let key = full_name(model, graph, thing);
        let type_name = without_generics(&model.items[type_item.index()].name);
        let mut names: Vec<String> = enum_variants
            .iter()
            .map(|&v| {
                let n = &model.items[v.index()].name;
                n.rsplit("::").next().unwrap_or(n).to_owned()
            })
            .collect();
        names.sort();
        diagnostics.push(Diagnostic {
            lint: Lint::Size(super::SizeLint::WideEnum),
            key,
            message: format!(
                "`{type_name}` is wide: it has {}, more than {most}",
                counted(enum_variants.len(), "variant")
            ),
            location: item_location(model, type_item),
            notes: vec![format!("variants: {}", listed(&names))],
            picture: Picture::Bar {
                label: "variants".to_owned(),
                length: enum_variants.len(),
                most,
            },
        });
    }
    diagnostics
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lint::SizeLint;
    use crate::model::tests::Sample;

    fn report(sample: &Sample) -> Vec<(Lint, String)> {
        let graph = Graph::new(&sample.model);
        check(&sample.model, &graph, None)
            .into_iter()
            .map(|d| (d.lint, d.key))
            .collect()
    }

    #[test]
    fn non_serde_structs_with_more_than_fifteen_fields_are_wide() {
        let mut sample = Sample::new();
        let m = sample.module("walk");
        let ctx = sample.item(m, "SolveCtx", ItemKind::Type);
        for i in 0..MOST_FIELDS {
            sample.member(ctx, m, &format!("SolveCtx::f{i}"), ItemKind::Field);
        }
        let marker = sample.member(ctx, m, "SolveCtx::_marker", ItemKind::Field);
        sample.model.items[marker.index()].holds_nothing = true;
        assert_eq!(report(&sample), Vec::<(Lint, String)>::new());

        sample.member(ctx, m, "SolveCtx::f_extra", ItemKind::Field);
        assert_eq!(
            report(&sample),
            [(Lint::Size(SizeLint::WideStruct), "p::walk::SolveCtx".into())]
        );

        sample
            .model
            .derives
            .insert(ctx, vec!["Serialize".to_owned()]);
        assert_eq!(report(&sample), Vec::<(Lint, String)>::new());
    }

    #[test]
    fn enums_with_more_than_twenty_five_variants_are_wide() {
        let mut sample = Sample::new();
        let m = sample.module("errors");
        let err = sample.item(m, "MegaError", ItemKind::Type);
        for i in 0..MOST_VARIANTS {
            sample.member(err, m, &format!("MegaError::V{i}"), ItemKind::Variant);
        }
        assert_eq!(report(&sample), Vec::<(Lint, String)>::new());
        sample.member(err, m, "MegaError::Extra", ItemKind::Variant);
        assert_eq!(
            report(&sample),
            [(
                Lint::Size(SizeLint::WideEnum),
                "p::errors::MegaError".into()
            )]
        );
    }

    #[test]
    fn a_wide_enum_of_subcommands_is_spared_only_with_clap_derives() {
        let mut sample = Sample::new();
        let m = sample.module("args");
        let wide = |sample: &mut Sample, name: &str, derive: &str| {
            let ty = sample.item(m, name, ItemKind::Type);
            for i in 0..=MOST_VARIANTS {
                sample.member(ty, m, &format!("{name}::V{i}"), ItemKind::Variant);
            }
            sample.model.derives.insert(ty, vec![derive.to_owned()]);
        };
        wide(&mut sample, "Command", "Subcommand");
        // Another derive is no command line's schema.
        wide(&mut sample, "Choice", "Debug");
        let both = [
            (Lint::Size(SizeLint::WideEnum), "p::args::Choice".into()),
            (Lint::Size(SizeLint::WideEnum), "p::args::Command".into()),
        ];
        let sorted = |sample: &Sample| {
            let mut found = report(sample);
            found.sort();
            found
        };
        assert_eq!(sorted(&sample), both);
        sample.model.settings.wide_enum.clap_derives = true;
        assert_eq!(sorted(&sample), both[..1]);
    }
}
