//! An HTTP client. `send` makes one request and reads its response, on the
//! calling thread, and can be cancelled while it waits. `Collection` holds
//! saved requests and the variables they use. With the `workbench` feature,
//! `HttpClientPanel` edits a workspace's requests, sends them and shows the
//! responses.
mod collection;
pub mod content;
mod engine;
mod json;
#[cfg(feature = "workbench")]
mod workbench;
#[cfg(feature = "workbench")]
mod requests;
#[cfg(feature = "workbench")]
mod status;

pub use collection::*;
pub use engine::*;
pub use json::pretty as pretty_json;
#[cfg(feature = "workbench")]
pub use workbench::{
    Exchange, Exchanges, HttpClientPanel, HttpClientPlugin, HttpClientSystems, HttpClientView,
    Received, Shown,
};
#[cfg(feature = "workbench")]
pub use requests::{HttpRequests, RequestChange, changes};

#[cfg(test)]
mod tests;
