use anyhow::Context;
use neo4rs::{Graph, query};
use std::collections::{HashMap, HashSet};

use crate::handlers::models::*;
use crate::models::AppState;

/// Neo4j query shape shared by the node, edge and overview queries.
///
/// `visible_set` is a `HashSet` view over `visible_kinds`, kept alongside it so
/// the per-row membership checks in `fetch_nodes`/`fetch_edges` stay O(1)
/// without rebuilding the set per call.
pub struct GraphQuerySpec<'a> {
    pub repo_id: &'a str,
    pub depth: u32,
    pub rel_filter: &'a str,
    pub visible_kinds: &'a [&'a str],
    pub visible_set: &'a HashSet<&'a str>,
    pub include_other: bool,
}

/// Builds the overview node query: roots (no incoming CONTAINS) expanded by the
/// user-selected relationship filter up to `depth`. `$repo_name` stays a bound
/// parameter — never interpolated.
fn build_overview_node_query(rel_filter: &str, depth: u32) -> String {
    format!(
        "MATCH (root:Entity {{repo_name: $repo_name}})
         WHERE NOT ()-[:CONTAINS]->(root)
         MATCH (root)-[:{rel_filter}*0..{depth}]->(e:Entity)
         RETURN DISTINCT e.uuid, e.name, e.kind, e.fqn, e.signature, e.file_path, e.start_line",
        rel_filter = rel_filter,
        depth = depth,
    )
}

/// One-hop query for entities that are contained by any other entity — the
/// nested declarations the root closure cannot reach.
fn build_nested_node_query() -> &'static str {
    "MATCH ()-[:CONTAINS]->(e:Entity {repo_name: $repo_name})
     RETURN DISTINCT e.uuid, e.name, e.kind, e.fqn, e.signature, e.file_path, e.start_line"
}

/// Every `rel_filter` edge of the repository (the `other` kind is shown).
fn build_all_edge_query(rel_filter: &str) -> String {
    format!(
        "MATCH (a:Entity {{repo_name: $repo_name}})-[r:{rel_filter}]->(b:Entity {{repo_name: $repo_name}})
         RETURN DISTINCT a.uuid AS source, b.uuid AS target, type(r) AS rel"
    )
}

/// `rel_filter` edges whose two ends are visible.
fn build_visible_edge_query(rel_filter: &str, visible_list: &str) -> String {
    format!(
        "MATCH (a:Entity {{repo_name: $repo_name}})-[r:{rel_filter}]->(b:Entity {{repo_name: $repo_name}})
         WHERE a.kind IN [{visible_list}] AND b.kind IN [{visible_list}]
         RETURN DISTINCT a.uuid AS source, b.uuid AS target, type(r) AS rel"
    )
}

/// `rel_filter` edges between two hidden members (methods, fields), with the
/// [`build_member_columns`] of each end.
fn build_member_edge_query(rel_filter: &str, visible_list: &str) -> String {
    format!(
        "MATCH (m1:Entity {{repo_name: $repo_name}})-[r:{rel_filter}]->(m2:Entity {{repo_name: $repo_name}})
         WHERE NOT m1.kind IN [{visible_list}]
           AND NOT m2.kind IN [{visible_list}]
           AND m1.enclosing_class <> ''
           AND m2.enclosing_class <> ''
         RETURN DISTINCT type(r) AS rel, {source}, {target}",
        source = build_member_columns("m1", "source", visible_list),
        target = build_member_columns("m2", "target", visible_list),
    )
}

/// `<side>_class`, the member's `enclosing_class`; `<side>_contained`,
/// whether knot links it to a parent with `CONTAINS` (by FQN, or by name
/// within its file); `<side>_parents`, those parents of a visible kind.
fn build_member_columns(member: &str, side: &str, visible_list: &str) -> String {
    format!(
        "{member}.enclosing_class AS {side}_class,
         EXISTS {{ (:Entity {{repo_name: $repo_name}})-[:CONTAINS]->({member}) }} AS {side}_contained,
         [(p:Entity {{repo_name: $repo_name}})-[:CONTAINS]->({member})
             WHERE p.kind IN [{visible_list}] | p.uuid] AS {side}_parents"
    )
}

/// The visible entities of the repository, grouped by name.
fn build_visible_names_query(visible_list: &str) -> String {
    format!(
        "MATCH (c:Entity {{repo_name: $repo_name}})
         WHERE c.kind IN [{visible_list}]
         RETURN c.name AS name, collect(c.uuid) AS uuids"
    )
}

/// One end of an edge between hidden members.
#[derive(Debug)]
struct Member {
    /// Its `enclosing_class`.
    class_name: String,
    /// Whether knot links it to a parent with `CONTAINS`.
    contained: bool,
    /// Those parents of a visible kind.
    parents: Vec<String>,
}

#[derive(Debug)]
struct MemberEdge {
    rel: String,
    source: Member,
    target: Member,
}

/// The visible classes `member` belongs to. A member knot links to a parent
/// gets its visible parents, none when they are all hidden. One without a
/// link (a Rust `impl` in another file than its struct) gets the one visible
/// entity named like its `enclosing_class`. A name several entities share
/// resolves to none: lifting the edge onto each of them drew calls to classes
/// nothing calls (issue #30).
fn member_classes<'a>(
    member: &'a Member,
    by_name: &'a HashMap<String, Vec<String>>,
) -> &'a [String] {
    if member.contained {
        return &member.parents;
    }
    match by_name.get(&member.class_name) {
        Some(uuids) if uuids.len() == 1 => uuids,
        _ => &[],
    }
}

/// Each edge between hidden members, as edges between their classes.
fn lift_member_edges(
    edges: &[MemberEdge],
    by_name: &HashMap<String, Vec<String>>,
) -> Vec<GraphEdgeResponse> {
    let mut lifted = Vec::new();
    for edge in edges {
        for source in member_classes(&edge.source, by_name) {
            for target in member_classes(&edge.target, by_name) {
                lifted.push(GraphEdgeResponse {
                    source: source.clone(),
                    target: target.clone(),
                    edge_type: edge.rel.clone(),
                });
            }
        }
    }
    lifted
}

/// `edges` between two different displayed nodes, each once.
fn keep_displayed_edges(
    edges: Vec<GraphEdgeResponse>,
    node_uuids: &HashSet<&str>,
) -> Vec<GraphEdgeResponse> {
    let mut seen = HashSet::new();
    edges
        .into_iter()
        .filter(|e| {
            !e.edge_type.is_empty()
                && e.source != e.target
                && node_uuids.contains(e.source.as_str())
                && node_uuids.contains(e.target.as_str())
                && seen.insert((e.source.clone(), e.target.clone(), e.edge_type.clone()))
        })
        .collect()
}

/// Fetches graph nodes from Neo4j starting from the root repository node.
pub async fn fetch_nodes(
    graph: &Graph,
    spec: &GraphQuerySpec<'_>,
) -> anyhow::Result<Vec<GraphNodeResponse>> {
    let node_q_str = build_overview_node_query(spec.rel_filter, spec.depth);
    let node_q = query(&node_q_str).param("repo_name", spec.repo_id);

    let mut rows = graph
        .execute(node_q)
        .await
        .context("Neo4j node query failed")?;

    let nested_q_str = build_nested_node_query();
    let nested_q = query(nested_q_str).param("repo_name", spec.repo_id);

    let mut nested_rows = graph
        .execute(nested_q)
        .await
        .context("Neo4j nested-node query failed")?;

    let mut nodes = Vec::new();
    let mut seen_uuids = HashSet::new();

    let mut process_row = |row: neo4rs::Row| {
        let uuid = row.get::<String>("e.uuid").unwrap_or_default();
        let name = row.get::<String>("e.name").unwrap_or_default();
        if uuid.is_empty() || name.is_empty() {
            return;
        }
        if !seen_uuids.insert(uuid.clone()) {
            return;
        }
        let kind: Option<String> = row.get::<String>("e.kind").ok();
        if let Some(ref k) = kind
            && !spec.include_other
            && !spec.visible_set.contains(k.as_str())
        {
            return;
        }
        let language = kind
            .as_ref()
            .and_then(|k| k.split('_').next().map(|s| s.to_string()));
        nodes.push(GraphNodeResponse {
            id: uuid,
            name,
            kind,
            language,
            fqn: row.get::<String>("e.fqn").ok(),
            signature: row.get::<String>("e.signature").ok(),
            file_path: row.get::<String>("e.file_path").ok(),
            start_line: row.get::<i64>("e.start_line").ok(),
        });
    };

    while let Ok(Some(row)) = rows.next().await {
        process_row(row);
    }
    while let Ok(Some(row)) = nested_rows.next().await {
        process_row(row);
    }

    Ok(nodes)
}

/// Fetches graph edges from Neo4j between the identified node UUIDs.
pub async fn fetch_edges(
    graph: &Graph,
    spec: &GraphQuerySpec<'_>,
    node_uuids: &HashSet<&str>,
) -> anyhow::Result<Vec<GraphEdgeResponse>> {
    let repo = spec.repo_id;
    let edges = if spec.include_other {
        let all_q = build_all_edge_query(spec.rel_filter);
        query_rows(graph, &all_q, repo, "entity edges", edge_from_row).await?
    } else if spec.visible_set.is_empty() {
        Vec::new()
    } else {
        let visible_list = spec
            .visible_kinds
            .iter()
            .map(|k| format!("'{}'", k))
            .collect::<Vec<_>>()
            .join(", ");
        let visible_q = build_visible_edge_query(spec.rel_filter, &visible_list);
        let mut edges = query_rows(graph, &visible_q, repo, "entity edges", edge_from_row).await?;
        let member_q = build_member_edge_query(spec.rel_filter, &visible_list);
        let members =
            query_rows(graph, &member_q, repo, "member edges", member_edge_from_row).await?;
        let names_q = build_visible_names_query(&visible_list);
        let by_name: HashMap<_, _> =
            query_rows(graph, &names_q, repo, "entity names", name_from_row)
                .await?
                .into_iter()
                .collect();
        edges.extend(lift_member_edges(&members, &by_name));
        edges
    };
    Ok(keep_displayed_edges(edges, node_uuids))
}

/// Runs `q` with `$repo_name` bound to `repo_id`, keeping the rows `parse`
/// accepts.
async fn query_rows<T>(
    graph: &Graph,
    q: &str,
    repo_id: &str,
    what: &str,
    parse: impl Fn(&neo4rs::Row) -> Option<T>,
) -> anyhow::Result<Vec<T>> {
    let mut rows = graph
        .execute(query(q).param("repo_name", repo_id))
        .await
        .with_context(|| format!("Failed to query {what}"))?;
    let mut parsed = Vec::new();
    while let Some(row) = rows
        .next()
        .await
        .with_context(|| format!("Failed to read {what}"))?
    {
        parsed.extend(parse(&row));
    }
    Ok(parsed)
}

fn edge_from_row(row: &neo4rs::Row) -> Option<GraphEdgeResponse> {
    Some(GraphEdgeResponse {
        source: row.get("source").ok()?,
        target: row.get("target").ok()?,
        edge_type: row.get("rel").ok()?,
    })
}

/// `None`, which skips the edge, when a column does not decode: taking the
/// member for one without a parent could lift the edge onto a homonym.
fn member_edge_from_row(row: &neo4rs::Row) -> Option<MemberEdge> {
    let member = |side: &str| {
        Some(Member {
            class_name: row.get(&format!("{side}_class")).ok()?,
            contained: row.get(&format!("{side}_contained")).ok()?,
            parents: row.get(&format!("{side}_parents")).ok()?,
        })
    };
    Some(MemberEdge {
        rel: row.get("rel").ok()?,
        source: member("source")?,
        target: member("target")?,
    })
}

fn name_from_row(row: &neo4rs::Row) -> Option<(String, Vec<String>)> {
    Some((row.get("name").ok()?, row.get("uuids").ok()?))
}

/// Fetches all nodes and edges for the overview graph.
pub async fn fetch_all_entities(
    state: &AppState,
    spec: &GraphQuerySpec<'_>,
) -> anyhow::Result<GraphResponse> {
    let graph = Graph::new(&state.neo4j_uri, &state.neo4j_user, &state.neo4j_password)
        .context("Failed to connect to Neo4j")?;

    let nodes = fetch_nodes(&graph, spec).await?;
    let node_uuids: HashSet<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
    let total = nodes.len();

    let edges = fetch_edges(&graph, spec, &node_uuids).await?;

    Ok(GraphResponse {
        root_id: None,
        nodes,
        edges,
        truncated: false,
        total_nodes_found: total,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_overview_node_query_contains_root_predicate() {
        let q = build_overview_node_query("CALLS", 2);
        assert!(q.contains("WHERE NOT ()-[:CONTAINS]->(root)"));
    }

    #[test]
    fn test_build_overview_node_query_interpolates_rel_filter_and_depth() {
        let q = build_overview_node_query("CALLS|EXTENDS", 3);
        assert!(q.contains("-[:CALLS|EXTENDS*0..3]->"));
        // Assert $repo_name is not interpolated (stays a parameter)
        assert!(q.contains("{repo_name: $repo_name}"));
        assert!(!q.contains("{repo_name: \""));
    }

    #[test]
    fn test_build_overview_node_query_no_limit() {
        let q = build_overview_node_query("CALLS", 2);
        assert!(!q.to_uppercase().contains("LIMIT"));
    }

    #[test]
    fn test_member_edge_query_returns_each_end_with_its_contains_parents() {
        let q = build_member_edge_query("CALLS", "'java_class'");
        assert!(q.contains("-[r:CALLS]->(m2:Entity {repo_name: $repo_name})"));
        assert!(q.contains("WHERE NOT m1.kind IN ['java_class']"));
        for (member, side) in [("m1", "source"), ("m2", "target")] {
            assert!(q.contains(&format!("{member}.enclosing_class AS {side}_class")));
            assert!(q.contains(&format!(
                "EXISTS {{ (:Entity {{repo_name: $repo_name}})-[:CONTAINS]->({member}) }} AS {side}_contained"
            )));
            assert!(q.contains(&format!(
                "[(p:Entity {{repo_name: $repo_name}})-[:CONTAINS]->({member})"
            )));
            assert!(q.contains(&format!("p.uuid] AS {side}_parents")));
        }
        assert!(q.contains("WHERE p.kind IN ['java_class'] | p.uuid]"));
        // No per-edge lookup by name: that made the overview 27x slower.
        assert!(!q.contains("{name:"));
    }

    #[test]
    fn test_visible_edge_and_name_queries_keep_repo_name_a_parameter() {
        for q in [
            build_all_edge_query("CALLS"),
            build_visible_edge_query("CALLS", "'java_class'"),
            build_visible_names_query("'java_class'"),
        ] {
            assert!(q.contains("{repo_name: $repo_name}"), "{q}");
        }
        assert!(
            build_visible_names_query("'java_class'").contains("WHERE c.kind IN ['java_class']")
        );
    }

    /// A member with these visible `CONTAINS` parents; none means no link.
    fn member(class_name: &str, parents: &[&str]) -> Member {
        Member {
            class_name: class_name.into(),
            contained: !parents.is_empty(),
            parents: parents.iter().map(|p| p.to_string()).collect(),
        }
    }

    /// A member whose `CONTAINS` parents are all of a hidden kind.
    fn member_of_hidden(class_name: &str) -> Member {
        Member {
            class_name: class_name.into(),
            contained: true,
            parents: Vec::new(),
        }
    }

    fn calls(source: Member, target: Member) -> MemberEdge {
        MemberEdge {
            rel: "CALLS".into(),
            source,
            target,
        }
    }

    fn names(entries: &[(&str, &[&str])]) -> HashMap<String, Vec<String>> {
        entries
            .iter()
            .map(|(name, uuids)| {
                (
                    name.to_string(),
                    uuids.iter().map(|u| u.to_string()).collect(),
                )
            })
            .collect()
    }

    fn pairs(edges: &[GraphEdgeResponse]) -> Vec<(&str, &str)> {
        edges
            .iter()
            .map(|e| (e.source.as_str(), e.target.as_str()))
            .collect()
    }

    #[test]
    fn test_lift_uses_the_contains_parent_not_every_homonym() {
        // c.Caller.run -> a.Helper.help, with b.Helper also in the repository.
        let by_name = names(&[
            ("Caller", &["caller"]),
            ("Helper", &["a-helper", "b-helper"]),
        ]);
        let edges = [calls(
            member("Caller", &["caller"]),
            member("Helper", &["a-helper"]),
        )];
        let lifted = lift_member_edges(&edges, &by_name);
        assert_eq!(pairs(&lifted), [("caller", "a-helper")]);
        assert_eq!(lifted[0].edge_type, "CALLS");
    }

    #[test]
    fn test_lift_without_parent_uses_a_unique_name_only() {
        // A Rust impl in another file than its struct has no CONTAINS parent.
        let by_name = names(&[
            ("Client", &["client"]),
            ("Store", &["store"]),
            ("Helper", &["h1", "h2"]),
        ]);
        let edges = [
            calls(member("Client", &["client"]), member("Store", &[])),
            calls(member("Client", &["client"]), member("Helper", &[])),
            calls(member("Client", &["client"]), member("Unknown", &[])),
        ];
        assert_eq!(
            pairs(&lift_member_edges(&edges, &by_name)),
            [("client", "store")]
        );
    }

    #[test]
    fn test_lift_drops_a_member_whose_parents_are_hidden() {
        // With kinds=classes, a default method of interface Shape is linked
        // to the hidden interface: it must not land on a class named Shape.
        let by_name = names(&[("Caller", &["caller"]), ("Shape", &["shape-class"])]);
        let edges = [calls(
            member("Caller", &["caller"]),
            member_of_hidden("Shape"),
        )];
        assert!(lift_member_edges(&edges, &by_name).is_empty());
    }

    #[test]
    fn test_lift_onto_every_contains_parent() {
        let by_name = names(&[]);
        let edges = [calls(member("A", &["a1", "a2"]), member("B", &["b"]))];
        assert_eq!(
            pairs(&lift_member_edges(&edges, &by_name)),
            [("a1", "b"), ("a2", "b")]
        );
    }

    #[test]
    fn test_keep_displayed_edges_drops_hidden_ends_self_loops_and_repeats() {
        let edge = |source: &str, target: &str, rel: &str| GraphEdgeResponse {
            source: source.into(),
            target: target.into(),
            edge_type: rel.into(),
        };
        let shown: HashSet<&str> = ["a", "b"].into_iter().collect();
        let kept = keep_displayed_edges(
            vec![
                edge("a", "b", "CALLS"),
                edge("a", "b", "CALLS"),
                edge("a", "b", "EXTENDS"),
                edge("a", "a", "CALLS"),
                edge("a", "hidden", "CALLS"),
                edge("b", "a", ""),
            ],
            &shown,
        );
        let kept: Vec<_> = kept
            .iter()
            .map(|e| (e.source.as_str(), e.target.as_str(), e.edge_type.as_str()))
            .collect();
        assert_eq!(kept, [("a", "b", "CALLS"), ("a", "b", "EXTENDS")]);
    }

    #[test]
    fn test_build_nested_node_query_is_one_hop() {
        let q = build_nested_node_query();
        assert!(q.contains("MATCH ()-[:CONTAINS]->(e:Entity {repo_name: $repo_name})"));
        assert!(!q.contains("*0.."));
        assert!(!q.contains("*1.."));
        // Projection columns check
        assert!(q.contains(
            "RETURN DISTINCT e.uuid, e.name, e.kind, e.fqn, e.signature, e.file_path, e.start_line"
        ));
    }
}
