const FORGE_SERVER: &str = "forge";

fn forge_label(tool: &str) -> Option<&'static str> {
    Some(match tool {
        "subagent_create" | "subagent_spawn" => "Start a head",
        "subagent_wait" => "Wait for heads",
        "subagent_send" => "Message a head",
        "subagent_list" => "List the heads",
        "subagent_interrupt" => "Interrupt a head",
        "subagent_close" => "Close a head",
        "subagent_merge" => "Merge a head",
        "forge_find" => "Look up Forge actions",
        "forge_describe" => "Describe a Forge action",
        "forge_read" => "Read Forge state",
        "forge_do" => "Run a Forge action",
        "forge_wait" => "Wait for Forge",
        "forge_batch" => "Run several Forge steps",
        "forge_install" => "Install a tool",
        "codegraph_explore" | "codegraph_search" | "index_explore" | "index_search" => {
            "Search the code index"
        }
        "browser_navigate" => "Open a page",
        "browser_back" => "Go back a page",
        "browser_snapshot" => "Read the page",
        "browser_click" => "Click on the page",
        "browser_type" => "Type on the page",
        "browser_press_key" => "Press a key",
        "browser_wait_for" => "Wait for the page",
        "browser_assert" => "Check the page",
        "browser_screenshot" => "Take a screenshot",
        "browser_console" => "Read the browser console",
        "browser_network" => "Read the network log",
        "browser_set_device" => "Change the device size",
        "browser_close" => "Close the browser tab",
        "browser_sign_in" => "Sign in on the page",
        "forge_ui_snapshot" => "Read the Forge window",
        "forge_ui_click" => "Click in Forge",
        "forge_ui_type" => "Type in Forge",
        "forge_ui_key" => "Press a key in Forge",
        "forge_ui_scroll" => "Scroll in Forge",
        "forge_ui_wait_for" => "Wait for the Forge window",
        "forge_ui_screenshot" => "Take a Forge screenshot",
        "forge_ui_assert" => "Check the Forge window",
        _ => return None,
    })
}

fn engine_label(tool: &str) -> Option<&'static str> {
    Some(match tool {
        "read" | "read_file" | "readfile" | "file_read" => "Read a file",
        "write" | "write_file" | "writefile" | "file_write" => "Write a file",
        "edit" | "edit_file" | "multiedit" | "str_replace_editor" | "replace" => "Edit a file",
        "apply_patch" | "patch" | "apply_diff" => "Apply a patch",
        "delete" | "delete_file" => "Delete a file",
        "notebookedit" | "notebook_edit" => "Edit a notebook",
        "bash" | "shell" | "exec_command" | "run_command" | "run_terminal_cmd" | "terminal" => {
            "Run a command"
        }
        "bashoutput" | "write_stdin" => "Read command output",
        "killshell" | "killbash" => "Stop a command",
        "grep" | "codebase_search" | "grep_search" => "Search the code",
        "glob" | "file_search" => "Find files",
        "ls" | "list" | "list_dir" => "List a folder",
        "webfetch" | "web_fetch" | "fetch" => "Fetch a web page",
        "websearch" | "web_search" => "Search the web",
        "task" | "agent" => "Run a sub-agent",
        "todowrite" | "todo_write" | "update_plan" => "Update the plan",
        "exitplanmode" | "exit_plan_mode" => "Finish the plan",
        "askuserquestion" | "ask_user_question" => "Ask you a question",
        "view_image" => "Look at an image",
        "skill" => "Use a skill",
        _ => return None,
    })
}

fn words(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 4);
    let mut lower_before = false;
    for letter in text.chars() {
        if matches!(letter, '_' | '-' | '.' | ' ') {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            lower_before = false;
        } else {
            if letter.is_uppercase() && lower_before {
                out.push(' ');
            }
            lower_before = letter.is_lowercase() || letter.is_ascii_digit();
            out.extend(letter.to_lowercase());
        }
    }
    out.trim_end().to_owned()
}

fn capitalised(text: &str) -> String {
    let mut letters = text.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => String::new(),
    }
}

fn split_mcp(name: &str) -> Option<(&str, &str)> {
    name.strip_prefix("mcp__")?.split_once("__")
}

pub fn tool_label(name: &str) -> String {
    if name.contains(char::is_whitespace) {
        return name.to_owned();
    }
    let (server, tool) = match split_mcp(name) {
        Some((server, tool)) => (Some(server), tool),
        None => (None, name),
    };
    let lowered = tool.to_ascii_lowercase();
    let short = lowered
        .trim_end_matches("tool_call")
        .trim_end_matches("toolcall");
    let ours = server.is_none_or(|server| server.eq_ignore_ascii_case(FORGE_SERVER));
    if ours {
        if let Some(label) = forge_label(short) {
            return label.to_owned();
        }
        if server.is_none()
            && let Some(label) = engine_label(short)
        {
            return label.to_owned();
        }
    }
    let spaced = words(tool.trim_end_matches("ToolCall"));
    let spaced = if spaced.is_empty() {
        name.to_owned()
    } else {
        capitalised(&spaced)
    };
    match server.filter(|server| !server.eq_ignore_ascii_case(FORGE_SERVER)) {
        Some(server) => format!("{spaced} ({})", words(server)),
        None => spaced,
    }
}
