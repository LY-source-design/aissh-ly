// tigger：HTTP trigger 层
// 依赖 api（DTO/接口）、domain、agent_runtime

pub mod http;

pub use http::agent_controller::AppState;
pub use http::ui_tool_socket::UiSocketHub;
pub use http::router;
