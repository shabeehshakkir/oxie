pub mod finder;
pub mod index;
pub mod query;

pub use finder::{Finder, PageHit};
pub use index::{DocumentSearchIndex, IndexedPage};
pub use query::{SearchMatch, SearchOptions, SearchResult, search_index, search_index_detailed};
