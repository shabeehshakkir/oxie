pub mod finder;
pub mod index;
mod packed;
pub mod passages;
pub mod query;

pub use finder::{Finder, PageHit};
pub use index::{DocumentSearchIndex, IndexedPage};
pub use passages::{Passage, page_mentions, passages_for};
pub use query::{SearchMatch, SearchOptions, SearchResult, search_index, search_index_detailed};
