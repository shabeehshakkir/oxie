pub mod index;
pub mod query;

pub use index::DocumentSearchIndex;
pub use query::{SearchMatch, SearchOptions, SearchResult, search_index, search_index_detailed};
