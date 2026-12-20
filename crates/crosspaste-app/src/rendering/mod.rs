//! Background paste asset rendering services shared across desktop platforms.

pub mod open_graph_service;

pub use open_graph_service::{
    OpenGraphMetadata, OpenGraphScheduler, OpenGraphService, extract_open_graph,
};
