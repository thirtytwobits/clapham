//! Discovery of a selection, and the operation-name tree read one node at a time.
use std::collections::BTreeMap;
use std::ops::Bound;

use serde::{Deserialize, Serialize};

use crate::{Gate, OAuthContext, Operation, Selection};

/// The operations of one selection that `clapham.describe` lists to one grant.
///
/// Obtained from [`crate::ComposedSet::discovery`], which has already applied the
/// checks that refuse discovery as a whole. The gate is consulted for an operation only
/// when a method reaches it; nothing here admits a call.
#[derive(Clone, Copy)]
pub struct Discovery<'a> {
    gate: &'a dyn Gate,
    selection: &'a Selection,
    auth: &'a OAuthContext,
}

impl std::fmt::Debug for Discovery<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Discovery").finish_non_exhaustive()
    }
}

impl<'a> Discovery<'a> {
    pub(crate) fn new(
        gate: &'a dyn Gate,
        selection: &'a Selection,
        auth: &'a OAuthContext,
    ) -> Self {
        Self {
            gate,
            selection,
            auth,
        }
    }

    /// Whether `operation` is selected and admitted: the grant holds its required scopes
    /// and the gate allows it.
    pub fn admits(&self, operation: &Operation) -> bool {
        self.selection.contains(operation.name.as_str())
            && crate::selection::admits(self.gate, self.auth, operation)
    }

    /// The admitted operations, in complete-name order.
    pub fn admitted(self) -> impl Iterator<Item = &'a Operation> + 'a {
        self.selection
            .range::<(Bound<&str>, Bound<&str>)>((Bound::Unbounded, Bound::Unbounded))
            .filter(move |operation| self.admits(operation))
    }

    /// The admitted operations after the complete name `after`, in complete-name order.
    pub fn admitted_after<'b>(self, after: &'b str) -> impl Iterator<Item = &'a Operation> + 'b
    where
        'a: 'b,
    {
        self.selection
            .range((Bound::Excluded(after), Bound::Unbounded))
            .filter(move |operation| self.admits(operation))
    }

    /// The deepest admitted node along `path`.
    ///
    /// The gate is consulted only for operations at or below the path's prefixes,
    /// stopping at the first admitted operation under each.
    pub fn locate<S: AsRef<str>>(self, path: &[S]) -> Located<'a> {
        let (depth, operation) = locate(self, &segments(path));
        Located { depth, operation }
    }

    /// The admitted children of `node` (empty for the root), continuing after the child
    /// segment `after`.
    ///
    /// Children come in the order their first operation appears in complete-name order,
    /// so a resumed read neither repeats nor skips a child. The gate is consulted for
    /// each operation at most once, and below a child only until one is admitted.
    pub fn children(self, node: &str, after: Option<&str>) -> impl Iterator<Item = Child> + 'a {
        self.candidates(node, after).filter_map(Candidate::admit)
    }

    /// The candidate children of `node`, as [`Self::children`] reads them, before the
    /// gate is consulted. A reader that stops before admitting a candidate can resume
    /// after the last candidate it admitted or rejected.
    pub fn candidates(
        self,
        node: &str,
        after: Option<&str>,
    ) -> impl Iterator<Item = Candidate<'a>> + 'a {
        Pending::children(self, node, after).map(Candidate)
    }
}

impl<'a> Names<'a> for Discovery<'a> {
    fn first(self, start: Bound<&str>, end: Bound<&str>) -> Option<&'a Operation> {
        self.selection.range((start, end)).next()
    }
    fn get(self, name: &str) -> Option<&'a Operation> {
        self.selection.get(name)
    }
    fn admits(self, operation: &Operation) -> bool {
        Discovery::admits(&self, operation)
    }
}

/// One child of a node in the operation-name tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Child {
    /// The child's name segment.
    pub segment: String,
    /// Whether the child is itself an admitted operation.
    pub operation: bool,
    /// Whether admitted operations lie below the child.
    pub group: bool,
    /// The child operation's title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The child operation's description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// A child of a node, read but not yet admitted.
pub struct Candidate<'a>(Pending<'a, Discovery<'a>>);

impl std::fmt::Debug for Candidate<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Candidate")
            .field("segment", &self.0.segment)
            .finish_non_exhaustive()
    }
}

impl Candidate<'_> {
    /// The child's name segment.
    pub fn segment(&self) -> &str {
        &self.0.segment
    }

    /// The largest summary the child can have once admitted, without consulting the gate.
    pub fn bound(&self) -> Child {
        self.0.bound()
    }

    /// Consult the gate: the child's summary, or `None` when nothing in it is admitted.
    pub fn admit(self) -> Option<Child> {
        self.0.admit()
    }
}

/// The deepest admitted node along a path, without its children.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Located<'a> {
    /// How many leading segments of the path name the node; zero is the root.
    pub depth: usize,
    /// The node's descriptor, when the node is an admitted operation.
    pub operation: Option<&'a Operation>,
}

/// The deepest admitted node along a path, with its admitted children.
///
/// A node exists when it is an admitted operation or when admitted operations lie
/// below it; the root always exists. Only the leading segments that can appear in an
/// operation name are considered, so trailing arguments end the path.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resolution {
    /// How many leading segments of the path name the node; zero is the root.
    pub depth: usize,
    /// The node's descriptor, when the node is an admitted operation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<Operation>,
    /// The node's children, in the order [`Discovery::children`] yields them.
    pub children: Vec<Child>,
}

impl Resolution {
    /// Resolve `path` within a catalogue that has already been admitted, such as the
    /// result of `clapham.describe`. The result matches [`Discovery::locate`] and
    /// [`Discovery::children`] over the same admitted operations.
    pub fn from_catalogue<S: AsRef<str>>(
        operations: impl IntoIterator<Item = Operation>,
        path: &[S],
    ) -> Self {
        let catalogue = Catalogue(
            operations
                .into_iter()
                .map(|operation| (operation.name.to_string(), operation))
                .collect(),
        );
        let path = segments(path);
        let (depth, operation) = locate(&catalogue, &path);
        let node = path[..depth].join(".");
        Self {
            depth,
            operation: operation.cloned(),
            children: Pending::children(&catalogue, &node, None)
                .filter_map(Pending::admit)
                .collect(),
        }
    }
}

/// Name-ordered operations, read by range, and the admission check that applies to them.
trait Names<'n>: Copy {
    fn first(self, start: Bound<&str>, end: Bound<&str>) -> Option<&'n Operation>;
    fn get(self, name: &str) -> Option<&'n Operation>;
    fn admits(self, operation: &Operation) -> bool;
}

struct Catalogue(BTreeMap<String, Operation>);

impl<'a> Names<'a> for &'a Catalogue {
    fn first(self, start: Bound<&str>, end: Bound<&str>) -> Option<&'a Operation> {
        let ordered = match (start, end) {
            (Bound::Excluded(start), Bound::Excluded(end)) => start < end,
            (
                Bound::Included(start) | Bound::Excluded(start),
                Bound::Included(end) | Bound::Excluded(end),
            ) => start <= end,
            _ => true,
        };
        if !ordered {
            return None;
        }
        self.0
            .range::<str, _>((start, end))
            .next()
            .map(|(_, operation)| operation)
    }
    fn get(self, name: &str) -> Option<&'a Operation> {
        self.0.get(name)
    }
    fn admits(self, _: &Operation) -> bool {
        true
    }
}

/// The leading segments of `path` that can form part of an operation name.
fn segments<S: AsRef<str>>(path: &[S]) -> Vec<&str> {
    let mut length = 0usize;
    path.iter()
        .map(AsRef::as_ref)
        .take_while(|segment| {
            length += segment.len() + usize::from(length > 0);
            !segment.is_empty()
                && length <= 128
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
        })
        .collect()
}

fn locate<'n, N: Names<'n>>(names: N, path: &[&str]) -> (usize, Option<&'n Operation>) {
    for depth in (1..=path.len()).rev() {
        let node = path[..depth].join(".");
        let operation = names.get(&node).filter(|operation| names.admits(operation));
        if operation.is_some() || below(names, &node) {
            return (depth, operation);
        }
    }
    (0, None)
}

/// Whether an admitted operation lies below the non-root node `node`.
fn below<'n, N: Names<'n>>(names: N, node: &str) -> bool {
    let start = format!("{node}.");
    // `/` follows `.` in ASCII, so this bound ends the names that start with `start`.
    let end = format!("{node}/");
    let mut last: Option<String> = None;
    loop {
        let from = last
            .as_deref()
            .map_or(Bound::Included(start.as_str()), Bound::Excluded);
        let Some(operation) = names.first(from, Bound::Excluded(&end)) else {
            return false;
        };
        if names.admits(operation) {
            return true;
        }
        last = Some(operation.name.to_string());
    }
}

/// A child read from the tree, with what admitting it needs.
struct Pending<'n, N> {
    names: N,
    segment: String,
    kind: Kind<'n>,
}

enum Kind<'n> {
    /// The child is an operation; its descendants, if any, follow it.
    Operation(&'n Operation),
    /// The child has descendants and no operation of its own; `node` is its name.
    Group(String),
}

impl<'n, N: Names<'n>> Pending<'n, N> {
    fn children(names: N, node: &str, after: Option<&str>) -> impl Iterator<Item = Self> + 'n
    where
        N: 'n,
    {
        let prefix = if node.is_empty() {
            String::new()
        } else {
            format!("{node}.")
        };
        let end = (!node.is_empty()).then(|| format!("{node}/"));
        // After a child with an operation of its own, resume after that operation; its
        // descendants are skipped when reached. Otherwise resume after its descendants.
        let mut from = after.map(|after| {
            let child = format!("{prefix}{after}");
            if names.get(&child).is_some() {
                (child, false)
            } else {
                (format!("{child}/"), true)
            }
        });
        std::iter::from_fn(move || {
            loop {
                let start = match &from {
                    None if prefix.is_empty() => Bound::Unbounded,
                    None => Bound::Included(prefix.as_str()),
                    Some((name, false)) => Bound::Excluded(name.as_str()),
                    Some((name, true)) => Bound::Included(name.as_str()),
                };
                let end = end.as_deref().map_or(Bound::Unbounded, Bound::Excluded);
                let operation = names.first(start, end)?;
                let name = operation.name.as_str();
                let rest = &name[prefix.len()..];
                match rest.split_once('.') {
                    // A child's own operation sorts before its descendants.
                    None => {
                        from = Some((name.to_owned(), false));
                        return Some(Self {
                            names,
                            segment: rest.to_owned(),
                            kind: Kind::Operation(operation),
                        });
                    }
                    Some((segment, _)) => {
                        let node = format!("{prefix}{segment}");
                        from = Some((format!("{node}/"), true));
                        if names.get(&node).is_none() {
                            return Some(Self {
                                names,
                                segment: segment.to_owned(),
                                kind: Kind::Group(node),
                            });
                        }
                    }
                }
            }
        })
    }

    fn bound(&self) -> Child {
        match self.kind {
            Kind::Operation(operation) => Child {
                segment: self.segment.clone(),
                operation: true,
                group: true,
                title: operation.title.clone(),
                description: Some(operation.description.clone()),
            },
            Kind::Group(_) => Child {
                segment: self.segment.clone(),
                operation: false,
                group: true,
                title: None,
                description: None,
            },
        }
    }

    fn admit(self) -> Option<Child> {
        let (admitted, group, operation) = match &self.kind {
            Kind::Operation(operation) => {
                let admitted = self.names.admits(operation);
                (
                    admitted,
                    below(self.names, operation.name.as_str()),
                    admitted.then_some(*operation),
                )
            }
            Kind::Group(node) => (false, below(self.names, node), None),
        };
        (admitted || group).then(|| Child {
            segment: self.segment,
            operation: admitted,
            group,
            title: operation.and_then(|operation| operation.title.clone()),
            description: operation.map(|operation| operation.description.clone()),
        })
    }
}
