use super::*;

#[test]
fn model_refresh_keeps_an_explicit_provider_and_reports_incomplete_options() {
    let command = handle_command("/model survey-model --provider=fixture --refresh");
    let GatewayCommandResult::SwitchModel { request } = command else {
        panic!("expected a model switch, got {command:?}");
    };
    assert_eq!(request.model, "fixture:survey-model");
    assert_eq!(request.provider.as_deref(), Some("fixture"));
    assert!(request.force_refresh);
    assert_eq!(request.scope, ModelSwitchScope::Default);

    for (input, hint) in [
        ("/model --refresh", "刷新网关模型目录需要指定模型名称"),
        ("/model --global", "用法：/model <名称>"),
        ("/model survey-model --provider", "用法：/model <名称>"),
        ("/model survey-model --provider=", "用法：/model <名称>"),
    ] {
        assert!(
            matches!(handle_command(input), GatewayCommandResult::Reply(text) if text.contains(hint)),
            "{input:?} should ask for the missing option value"
        );
    }
}

#[test]
fn informational_gateway_commands_return_guidance_without_dispatching_work() {
    assert!(matches!(
        handle_command("/model"),
        GatewayCommandResult::ShowModelPicker
    ));
    assert!(matches!(
        handle_command("/resume"),
        GatewayCommandResult::Resume(ResumeAction::List {
            allow_all: false,
            include_unnamed: false,
        })
    ));
    for (input, hint) in [
        ("/personality", "/personality <名称>"),
        ("/sethome", "/sethome <路径>"),
        ("/agents", "/background list"),
        ("/tasks", "/background list"),
        ("/voice", "取决于具体平台"),
        ("/resume search", "用法：/resume search"),
        ("/provider", "当前提供方"),
        ("/profile", "当前配置档"),
        ("/tools detailed report", "用法：/tools"),
        ("/sessions find", "用法：/sessions search"),
    ] {
        assert!(
            matches!(handle_command(input), GatewayCommandResult::Reply(text) if text.contains(hint)),
            "{input:?} should return guidance"
        );
    }
}

#[test]
fn gateway_command_recognition_skips_empty_input_and_uses_aliases() {
    assert_eq!(canonical_command_name(" /@fixturebot "), None);
    assert!(!is_registered_command_name("/"));
    assert!(is_registered_command_name("/MCP-RELOAD@fixturebot"));
    assert!(matches!(
        handle_command("/MCP-RELOAD@fixturebot"),
        GatewayCommandResult::ReloadMcp
    ));
    assert!(matches!(
        handle_command("park survey"),
        GatewayCommandResult::Unknown(text) if text == "不是有效的命令：park survey"
    ));
}

#[test]
fn w2_and_w6_resume_and_reload_command_parsing_and_config_gates() {
    assert!(matches!(
        handle_command("/resume all full"),
        GatewayCommandResult::Resume(ResumeAction::List {
            allow_all: true,
            include_unnamed: true,
        })
    ));
    assert!(matches!(
        handle_command("/resume search alpha build"),
        GatewayCommandResult::Resume(ResumeAction::Search {
            allow_all: false,
            include_unnamed: false,
            query,
        }) if query == "alpha build"
    ));
    assert!(matches!(
        handle_command("/resume <S1>"),
        GatewayCommandResult::Resume(ResumeAction::Switch {
            allow_all: false,
            include_unnamed: false,
            target,
        }) if target == "S1"
    ));
    assert!(matches!(
        handle_command("/reload"),
        GatewayCommandResult::ReloadSkills
    ));
    assert!(matches!(
        handle_command("/reload skills"),
        GatewayCommandResult::ReloadSkills
    ));
    assert!(matches!(
        handle_command("/reload mcp"),
        GatewayCommandResult::ReloadMcp
    ));
    assert!(matches!(
        handle_command("/reload bogus"),
        GatewayCommandResult::Reply(text) if text.contains("用法：/reload")
    ));
    assert_eq!(
        command_config_gate("/verbose"),
        Some("display.tool_progress_command")
    );
    assert_eq!(command_config_gate("/status"), None);
}
