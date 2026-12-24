//! Search and filters, which can be combined.

use crate::stats::Category;
use crate::tree::{NodeId, SizeMode, Tree, flag};
use globset::{GlobBuilder, GlobMatcher};

pub const TICKS_PER_DAY: i64 = 24 * 3600 * 10_000_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeFilter {
    Category(Category),
    /// Lower case, without the dot. Empty for files without an extension.
    Extension(String),
}

/// What the user typed and chose. Empty fields do not limit anything.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    /// Part of the name, or a pattern if it contains `*` or `?`.
    pub name: String,
    pub kind: Option<TypeFilter>,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    /// Modified before this time, in 100-nanosecond intervals since 1601.
    pub before: Option<i64>,
    /// Modified at or after this time.
    pub after: Option<i64>,
}

impl Filter {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    /// Prepares the filter for many comparisons.
    pub fn compile(&self) -> Matcher {
        let text = self.name.trim().to_lowercase();
        let name = if text.is_empty() {
            NameTest::Any
        } else if text.contains(['*', '?']) {
            // While a pattern is being typed it can be invalid, such as `[`. Then it is
            // compared as ordinary text.
            GlobBuilder::new(&text)
                .backslash_escape(false)
                .build()
                .map_or_else(|_| NameTest::Part(text.clone()), |g| NameTest::Pattern(g.compile_matcher()))
        } else {
            NameTest::Part(text)
        };
        Matcher { name, filter: self.clone() }
    }
}

#[derive(Debug)]
enum NameTest {
    Any,
    Part(String),
    Pattern(GlobMatcher),
}

#[derive(Debug)]
pub struct Matcher {
    name: NameTest,
    filter: Filter,
}

impl Matcher {
    /// True for a file that fits all conditions. Folders never match.
    pub fn matches(&self, t: &Tree, n: NodeId, mode: SizeMode) -> bool {
        if t.has(n, flag::DIR | flag::LINK | flag::EXCLUDED | flag::REMOVED) {
            return false;
        }
        let f = &self.filter;
        let (size, modified) = (t.size(n, mode), t.modified(n));
        // The cheap tests come first; most files end here.
        f.min_size.is_none_or(|m| size >= m)
            && f.max_size.is_none_or(|m| size <= m)
            && f.before.is_none_or(|b| modified > 0 && modified < b)
            && f.after.is_none_or(|a| modified >= a)
            && match &f.kind {
                None => true,
                Some(TypeFilter::Category(c)) => Category::of_extension(t.extension_name(n)) == *c,
                Some(TypeFilter::Extension(e)) => t.extension_name(n) == e,
            }
            && match &self.name {
                NameTest::Any => true,
                NameTest::Part(p) => t.name(n).to_lowercase().contains(p.as_str()),
                NameTest::Pattern(g) => g.is_match(t.name(n).to_lowercase()),
            }
    }
}
