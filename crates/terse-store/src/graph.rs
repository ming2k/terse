//! The knowledge graph: typed objects and the relations between them.
//!
//! This tier is *schema-complete but not yet surfaced in the UI* — the tables,
//! the vocabulary and the round-trip tests exist so that when the graph views
//! land, the persistence question is already answered. Keeping it as a separate
//! module rather than a section of `lib.rs` means "unused today" is visible at
//! the top level instead of hidden in a thousand-line file.

use rusqlite::{Connection, params};

use crate::codes;
use crate::entity::{Importance, ObjectType, Origin, RelationType};
use crate::error::Result;
use crate::{ObjectRow, RelationRow};

pub(crate) fn add_object(
    conn: &Connection,
    object_type: ObjectType,
    canonical_text: &str,
    importance: Importance,
    origin: Origin,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO knowledge_objects (type, canonical_text, importance, status, origin, confirmed)
         VALUES (?1, ?2, ?3, 'draft', ?4, 0)",
        params![
            codes::object_type(&object_type),
            canonical_text,
            codes::importance(&importance),
            codes::origin(&origin),
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

pub(crate) fn list_objects(conn: &Connection) -> Result<Vec<ObjectRow>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, type, canonical_text, importance, status, confirmed
           FROM knowledge_objects ORDER BY updated_at DESC, id DESC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(ObjectRow {
            id: r.get(0)?,
            object_type: codes::decode_object_type(r.get(1)?),
            canonical_text: r.get(2)?,
            importance: codes::decode_importance(r.get(3)?),
            status: codes::decode_object_status(r.get::<_, String>(4)?),
            confirmed: r.get::<_, i64>(5)? != 0,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub(crate) fn add_relation(
    conn: &Connection,
    source: i64,
    rel: RelationType,
    target: i64,
    origin: Origin,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO relations (source_id, type, target_id, origin, confirmed)
         VALUES (?1, ?2, ?3, ?4, 0)",
        params![
            source,
            codes::relation_type(&rel),
            target,
            codes::origin(&origin)
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

pub(crate) fn list_relations(conn: &Connection) -> Result<Vec<RelationRow>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, source_id, type, target_id, confirmed FROM relations ORDER BY id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(RelationRow {
            id: r.get(0)?,
            source: r.get(1)?,
            rel: codes::decode_relation_type(r.get(2)?),
            target: r.get(3)?,
            confirmed: r.get::<_, i64>(4)? != 0,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    #[test]
    fn objects_and_relations_round_trip() {
        let s = Store::open_memory().unwrap();
        let a = s
            .add_object(
                ObjectType::Concept,
                "B+ tree index",
                Importance::Core,
                Origin::User,
            )
            .unwrap();
        let b = s
            .add_object(
                ObjectType::Concept,
                "hash index",
                Importance::Normal,
                Origin::User,
            )
            .unwrap();
        s.add_relation(a, RelationType::ConfusedWith, b, Origin::User)
            .unwrap();

        let objects = s.list_objects().unwrap();
        assert_eq!(objects.len(), 2);
        assert_eq!(objects[0].importance, Importance::Normal);
        assert_eq!(objects[1].importance, Importance::Core);

        let relations = s.list_relations().unwrap();
        assert_eq!(relations.len(), 1);
        assert_eq!(relations[0].rel, RelationType::ConfusedWith);
        assert_eq!(relations[0].source, a);
        assert_eq!(relations[0].target, b);
    }

    #[test]
    fn relations_require_existing_endpoints() {
        let s = Store::open_memory().unwrap();
        assert!(
            s.add_relation(1, RelationType::Supports, 2, Origin::User)
                .is_err()
        );
    }
}
