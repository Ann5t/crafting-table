use serde_json::{Value, json};

pub(super) const NAME: &str = "get_device_info";
pub(super) const DESCRIPTION: &str = "在当前选中的执行端查询实际设备编号、系统、程序架构、逻辑 CPU 数和可识别的硬件型号。仅接受空参数。";
pub(super) const INSTRUCTIONS: &str = "用户询问本轮执行在哪台设备、这台设备的实际系统或硬件时，先调用 get_device_info 核对。结果来自当前执行端。只陈述工具返回的事实，客户端设备与其他设备需单独确认。";

pub(super) fn parameters() -> Value {
    json!({"type":"object","properties":{},"additionalProperties":false})
}

pub(super) fn inspect(device: &str, arguments: &Value) -> Value {
    if !arguments.as_object().is_some_and(|args| args.is_empty()) {
        return json!({"error":"设备查询仅接受空参数，查询范围是当前执行端。"});
    }
    let mut info = crate::research::node_info();
    info["device_id"] = json!(device);
    info
}
