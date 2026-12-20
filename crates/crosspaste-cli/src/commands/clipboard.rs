//! Clipboard content commands (`copy`, `paste`, `history`, `pick`, `watch`, `delete`, `edit`).

use std::fs::{self, File};
use std::io::{self, IsTerminal, Write};

use crosspaste_app::cli::api::{
    CliCopyRequest, CliCopyResponse, CliMessageDto, CliPasteDetailDto, CliPasteListDto,
    CliPasteSummaryDto, CliPasteUpdateRequest, CliTagDto,
};
use crosspaste_app::cli::image_transcoder::MAX_BOX_PX;

use crate::format::{
    EDITABLE_PASTE_TYPES, collapse_preview_whitespace, create_private_edit_temp_dir,
    edit_temp_file_name, format_relative_time, format_size, normalize_edited_content,
    print_paste_rows, resolve_editor, run_editor, sanitize_terminal_text,
};
use crate::pick::model::{PickFilters, PickState};
use crate::pick::tui::{PickOutcome, PickTui};
use crate::terminal::{install_terminal_guard, terminal_size};
use crate::terminal_image::{
    InlineImageRenderer, SixelFetchOutcome, TerminalImageDisplay, resolve_terminal_image_display,
    sixel_pixel_box,
};
use crate::transport::{CliClient, CliClientError};

use super::{
    CliRunContext, EXIT_CANCELLED, EXIT_ERROR, EXIT_OK, HistoryArgs, ListFormat, PasteArgs,
    PickArgs, SortOrder, WatchArgs, WatchFormat, build_list_query, build_watch_query, colorize,
    print_json, print_message, run_cli,
};

pub(super) async fn cmd_copy(ctx: CliRunContext, content: String) -> u8 {
    run_cli(ctx, false, |client| {
        let content = content.clone();
        async move {
            let body = serde_json::to_string(&CliCopyRequest { text: content })
                .map_err(|e| CliClientError::Other(e.to_string()))?;
            let response: CliCopyResponse = client.post_json("/cli/copy", &body, None).await?;
            if ctx.json {
                print_json(&response);
            } else {
                println!("Copied to CrossPaste (id={}).", response.id);
            }
            Ok(EXIT_OK)
        }
    })
    .await
}

pub(super) async fn cmd_paste(ctx: CliRunContext, args: PasteArgs) -> u8 {
    run_cli(ctx, false, |client| {
        let raw = args.raw;
        let summary = args.summary;
        let no_newline = args.no_newline;
        let id = args.id;
        async move {
            let base = id
                .map(|id| format!("/cli/paste/{id}"))
                .unwrap_or_else(|| "/cli/paste/latest".to_owned());
            let path = if raw {
                format!("{base}?includeRaw=true")
            } else {
                base
            };
            let detail: CliPasteDetailDto = client.get_json(&path, None).await?;
            if raw && detail.type_name == "image" {
                return Ok(stream_raw_image(&detail));
            }
            if raw {
                if detail.raw_content.is_none() && detail.content.is_some() {
                    eprintln!(
                        "Error: the running CrossPaste app does not support --raw yet; update (or restart) the app, or use --summary instead."
                    );
                    return Ok(EXIT_ERROR);
                }
                return Ok(print_content_only(
                    &detail,
                    detail.raw_content.as_deref(),
                    no_newline,
                ));
            }
            if summary {
                return Ok(print_content_only(
                    &detail,
                    detail.content.as_deref(),
                    no_newline,
                ));
            }
            if ctx.json {
                print_json(&detail);
                return Ok(EXIT_OK);
            }
            let fav = if detail.tagged { " [tagged]" } else { "" };
            let remote = if detail.remote { " (remote)" } else { "" };
            println!("Paste #{}{fav}{remote}", detail.id);
            println!("  Type:    {}", detail.type_name);
            println!("  Source:  {}", detail.source.as_deref().unwrap_or("-"));
            println!("  Size:    {}", format_size(detail.size));
            println!("  Time:    {}", format_relative_time(detail.create_time));
            println!("  Hash:    {}", detail.hash);
            if !detail.file_paths.is_empty() {
                println!("  Files:");
                for file_path in &detail.file_paths {
                    println!("    {file_path}");
                }
            }
            if let Some(content) = &detail.content
                && detail.file_paths.is_empty()
            {
                println!("  Content:");
                for line in content.lines() {
                    println!("    {line}");
                }
            }
            if detail.type_name == "image" && io::stdout().is_terminal() {
                render_paste_inline_images(&client, &detail).await;
            }
            Ok(EXIT_OK)
        }
    })
    .await
}

async fn render_paste_inline_images(client: &CliClient, detail: &CliPasteDetailDto) {
    let stdin_tty = io::stdin().is_terminal();
    let stdout_tty = io::stdout().is_terminal();
    let Some(display) = resolve_terminal_image_display(stdin_tty, stdout_tty) else {
        return;
    };
    let term_width = terminal_size().width as i64;
    let (sixel_w, sixel_h) = sixel_pixel_box(term_width, i64::from(MAX_BOX_PX), display);
    let mut renderer = InlineImageRenderer::new(
        Some(display.protocol),
        |chunk| {
            let mut stdout = io::stdout().lock();
            let _ = stdout.write_all(chunk.as_bytes());
            let _ = stdout.flush();
        },
        |note| println!("  {note}"),
    );
    renderer
        .render(&detail.file_paths, |index| async move {
            match client
                .get_raw_image(detail.id, index, sixel_w, sixel_h)
                .await
            {
                Ok(img) => SixelFetchOutcome::Image(img),
                Err(CliClientError::Http {
                    status: 503,
                    has_server_message: true,
                    message,
                }) => SixelFetchOutcome::Unavailable(message),
                Err(_) => SixelFetchOutcome::Skip,
            }
        })
        .await;
}

fn print_content_only(detail: &CliPasteDetailDto, content: Option<&str>, no_newline: bool) -> u8 {
    let Some(content) = content else {
        eprintln!(
            "Error: paste #{} ({}) has no content.",
            detail.id, detail.type_name
        );
        return EXIT_ERROR;
    };
    let mut stdout = io::stdout().lock();
    let res = if no_newline {
        stdout.write_all(content.as_bytes())
    } else {
        stdout
            .write_all(content.as_bytes())
            .and_then(|_| stdout.write_all(b"\n"))
    };
    if let Err(err) = res {
        eprintln!("Error: failed to write output: {err}");
        return EXIT_ERROR;
    }
    let _ = stdout.flush();
    EXIT_OK
}

fn stream_raw_image(detail: &CliPasteDetailDto) -> u8 {
    match detail.file_paths.as_slice() {
        [] => {
            eprintln!(
                "Error: the running CrossPaste app does not expose image file paths yet; update (or restart) the app."
            );
            EXIT_ERROR
        }
        [single] => match File::open(single) {
            Ok(mut file) => {
                let mut stdout = io::stdout().lock();
                if let Err(err) = io::copy(&mut file, &mut stdout) {
                    eprintln!(
                        "Error: cannot read the stored image of paste #{}: {err}",
                        detail.id
                    );
                    return EXIT_ERROR;
                }
                let _ = stdout.flush();
                EXIT_OK
            }
            Err(err) => {
                eprintln!(
                    "Error: cannot read the stored image of paste #{}: {err}",
                    detail.id
                );
                EXIT_ERROR
            }
        },
        many => {
            eprintln!(
                "Error: paste #{} contains {} images; --raw needs a single image. Paths:",
                detail.id,
                many.len()
            );
            for path in many {
                eprintln!("  {path}");
            }
            EXIT_ERROR
        }
    }
}

pub(super) async fn cmd_history(ctx: CliRunContext, args: HistoryArgs) -> u8 {
    let joined_query = args.query.join(" ");
    let search_query = (!joined_query.trim().is_empty()).then_some(joined_query);
    let format = args.format.unwrap_or(if ctx.json {
        ListFormat::Json
    } else {
        ListFormat::Table
    });

    run_cli(ctx, false, |client| {
        let qs = build_list_query(
            args.limit,
            &args.types,
            args.tag.as_deref(),
            args.sort,
            search_query.as_deref(),
        );
        let search_query = search_query.clone();
        async move {
            let list: CliPasteListDto = client.get_json(&format!("/cli/history{qs}"), None).await?;
            match format {
                ListFormat::Json => print_json(&list),
                ListFormat::Id => {
                    for item in &list.items {
                        println!("{}", item.id);
                    }
                }
                ListFormat::Table => {
                    if list.items.is_empty() {
                        match search_query {
                            None => println!("No pastes found."),
                            Some(q) => println!("No results found for \"{q}\"."),
                        }
                    } else {
                        println!("{} of {} pastes:", list.items.len(), list.total);
                        println!();
                        print_paste_rows(&list.items, true, true);
                    }
                }
            }
            Ok(EXIT_OK)
        }
    })
    .await
}

pub(super) async fn cmd_pick(ctx: CliRunContext, args: PickArgs) -> u8 {
    // External SIGTERM/SIGHUP/SIGINT/console-close must never strand the shell in raw mode on the
    // alternate screen (in-band Ctrl-C arrives as a key event).
    install_terminal_guard();

    // Probe once before entering raw mode: the Sixel DA1 probe runs its own raw-mode transaction,
    // and Ctrl-E editor round-trips reuse the cached result.
    let image_display =
        resolve_terminal_image_display(io::stdin().is_terminal(), io::stdout().is_terminal());

    let mut session_state: Option<PickState> = None;
    loop {
        match run_pick_session(ctx, &args, &mut session_state, image_display).await {
            PickSessionResult::Done(code) => return code,
            PickSessionResult::Edit(paste_id) => {
                let edit_code = cmd_edit(ctx, Some(paste_id)).await;
                if edit_code != EXIT_OK {
                    return edit_code;
                }
            }
        }
    }
}

enum PickSessionResult {
    Done(u8),
    Edit(i64),
}

async fn run_pick_session(
    ctx: CliRunContext,
    args: &PickArgs,
    session_state: &mut Option<PickState>,
    image_display: Option<TerminalImageDisplay>,
) -> PickSessionResult {
    let state_slot = std::sync::Arc::new(std::sync::Mutex::new(session_state.take()));
    let outcome_slot = std::sync::Arc::new(std::sync::Mutex::new(None::<PickOutcome>));

    let exit_code = run_cli(ctx, false, |client| {
        let state_slot = state_slot.clone();
        let outcome_slot = outcome_slot.clone();
        let initial_query = args.query.clone();
        let initial_types = args.types.clone();
        let initial_tag = args.tag.clone();
        let initial_sort = args.sort;
        let limit = args.limit;
        async move {
            let existing = state_slot.lock().unwrap_or_else(|e| e.into_inner()).take();
            let mut state = match existing {
                Some(existing) => existing,
                None => {
                    create_pick_state(
                        &client,
                        &initial_query,
                        &initial_types,
                        initial_tag.as_deref(),
                        initial_sort,
                    )
                    .await
                }
            };

            let mut tui = PickTui::new(client.clone(), &mut state, limit, image_display);
            let run_result = tui.run().await;
            *state_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(state);

            let outcome = run_result?;
            if let PickOutcome::Copied(ref item) = outcome {
                let response = copy_paste_by_id(&client, item.id).await?;
                report_picked_copy(ctx, item, &response);
            }
            *outcome_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
            Ok(EXIT_OK)
        }
    })
    .await;

    *session_state = state_slot.lock().unwrap_or_else(|e| e.into_inner()).take();
    if exit_code != EXIT_OK {
        return PickSessionResult::Done(exit_code);
    }

    match outcome_slot
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        Some(PickOutcome::Copied(_)) => PickSessionResult::Done(EXIT_OK),
        Some(PickOutcome::Edit(item)) => PickSessionResult::Edit(item.id),
        Some(PickOutcome::Cancelled) => PickSessionResult::Done(EXIT_CANCELLED),
        None => PickSessionResult::Done(EXIT_OK),
    }
}

async fn create_pick_state(
    client: &CliClient,
    query_words: &[String],
    types: &[String],
    tag: Option<&str>,
    sort: Option<SortOrder>,
) -> PickState {
    let tag_names: Vec<String> = client
        .get_json::<Vec<CliTagDto>>("/cli/tags", None)
        .await
        .map(|tags| tags.into_iter().map(|t| t.name).collect())
        .unwrap_or_default();

    let resolved_tag = tag.map(|given| {
        tag_names
            .iter()
            .find(|t| t.eq_ignore_ascii_case(given))
            .cloned()
            .unwrap_or_else(|| given.to_owned())
    });

    PickState::new(
        sanitize_terminal_text(&query_words.join(" ")),
        PickFilters {
            types: types.iter().map(|t| t.to_ascii_lowercase()).collect(),
            tag: resolved_tag,
            sort_newest: sort != Some(SortOrder::Oldest),
        },
        tag_names,
    )
}

async fn copy_paste_by_id(client: &CliClient, id: i64) -> Result<CliMessageDto, CliClientError> {
    match client
        .post_json::<CliMessageDto>(&format!("/cli/paste/{id}/copy"), "", None)
        .await
    {
        Ok(resp) => Ok(resp),
        Err(CliClientError::Http {
            status: 404,
            has_server_message: false,
            ..
        }) => Err(CliClientError::Other(
            "the running CrossPaste app does not support pick's copy yet; update (or restart) the app."
                .to_owned(),
        )),
        Err(err) => Err(err),
    }
}

fn report_picked_copy(ctx: CliRunContext, item: &CliPasteSummaryDto, response: &CliMessageDto) {
    if ctx.json {
        print_json(response);
        return;
    }
    let check = colorize("✔", "\x1b[32m");
    println!(
        "{check} Copied #{} ({}, {})",
        item.id,
        item.type_name,
        format_size(item.size)
    );
}

pub(super) async fn cmd_watch(ctx: CliRunContext, args: WatchArgs) -> u8 {
    let format = args.format.unwrap_or(if ctx.json {
        WatchFormat::Json
    } else {
        WatchFormat::Line
    });
    let qs = build_watch_query(&args.types, args.tag.as_deref());

    run_cli(ctx, true, |client| {
        let path = format!("/cli/watch{qs}");
        async move {
            match client
                .stream_lines(&path, |line| emit_watch_event(&line, format))
                .await
            {
                Ok(()) => Ok(EXIT_OK),
                Err(CliClientError::Http {
                    status: 404,
                    has_server_message: false,
                    ..
                }) => {
                    eprintln!(
                        "Error: the running CrossPaste app does not support 'watch'; please update the app."
                    );
                    Ok(EXIT_ERROR)
                }
                Err(err) => Err(err),
            }
        }
    })
    .await
}

fn emit_watch_event(line: &str, format: WatchFormat) {
    let Ok(item) = serde_json::from_str::<CliPasteSummaryDto>(line) else {
        eprintln!("Warning: skipped an unparseable watch event.");
        return;
    };
    let mut stdout = io::stdout().lock();
    let _ = match format {
        WatchFormat::Json => writeln!(stdout, "{line}"),
        WatchFormat::Id => writeln!(stdout, "{}", item.id),
        WatchFormat::Line => writeln!(stdout, "{}", collapse_preview_whitespace(&item.preview)),
    };
    let _ = stdout.flush();
}

pub(super) async fn cmd_delete(ctx: CliRunContext, id: i64) -> u8 {
    run_cli(ctx, false, |client| async move {
        let response: CliMessageDto = client
            .delete_json(&format!("/cli/paste/{id}"), None)
            .await?;
        print_message(ctx, &response);
        Ok(EXIT_OK)
    })
    .await
}

pub(super) async fn cmd_edit(ctx: CliRunContext, id: Option<i64>) -> u8 {
    let editor = resolve_editor();
    let fetched = std::sync::Arc::new(std::sync::Mutex::new(None::<CliPasteDetailDto>));
    let fetch_code = run_cli(ctx, false, |client| {
        let fetched = fetched.clone();
        async move {
            let base = id
                .map(|id| format!("/cli/paste/{id}"))
                .unwrap_or_else(|| "/cli/paste/latest".to_owned());
            let detail: CliPasteDetailDto = client
                .get_json(&format!("{base}?includeRaw=true"), None)
                .await?;
            *fetched.lock().unwrap_or_else(|e| e.into_inner()) = Some(detail);
            Ok(EXIT_OK)
        }
    })
    .await;
    if fetch_code != EXIT_OK {
        return fetch_code;
    }
    let Some(detail) = fetched.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return EXIT_ERROR;
    };

    if !EDITABLE_PASTE_TYPES.contains(&detail.type_name.as_str()) {
        eprintln!(
            "Error: paste #{} ({}) cannot be edited as text.",
            detail.id, detail.type_name
        );
        return EXIT_ERROR;
    }
    let Some(original) = detail.raw_content.as_deref().or(detail.content.as_deref()) else {
        eprintln!(
            "Error: paste #{} ({}) cannot be edited as text.",
            detail.id, detail.type_name
        );
        return EXIT_ERROR;
    };

    let temp_dir = match create_private_edit_temp_dir() {
        Ok(dir) => dir,
        Err(_) => {
            eprintln!("Error: could not create a private temporary directory for editing.");
            return EXIT_ERROR;
        }
    };
    let temp_file = temp_dir
        .path()
        .join(edit_temp_file_name(detail.id, &detail.type_name));
    if let Err(err) = fs::write(&temp_file, original) {
        eprintln!(
            "Error: cannot write the edit file {}: {err}",
            temp_file.display()
        );
        return EXIT_ERROR;
    }

    match run_editor(&editor, &temp_file) {
        Ok(0) => {}
        Ok(status) => {
            eprintln!("Error: editor '{editor}' failed (status {status}); paste left as is.");
            return EXIT_ERROR;
        }
        Err(err) => {
            eprintln!("Error: failed to launch editor '{editor}': {err}");
            return EXIT_ERROR;
        }
    }

    let raw_edited = match fs::read_to_string(&temp_file) {
        Ok(content) => content,
        Err(err) => {
            eprintln!(
                "Error: cannot read the edited file back from {}: {err}",
                temp_file.display()
            );
            return EXIT_ERROR;
        }
    };
    let edited = normalize_edited_content(original, &raw_edited);
    if edited == original {
        println!("No changes; paste left as is.");
        return EXIT_OK;
    }
    if edited.is_empty() {
        eprintln!("Error: edited content is empty; paste left as is.");
        return EXIT_ERROR;
    }

    let paste_id = detail.id;
    let expected_hash = detail.hash;
    run_cli(ctx, false, |client| {
        let edited = edited.clone();
        let expected_hash = expected_hash.clone();
        async move {
            let body = serde_json::to_string(&CliPasteUpdateRequest {
                content: edited,
                expected_hash,
            })
            .map_err(|e| CliClientError::Other(e.to_string()))?;
            match client
                .put_json::<CliMessageDto>(&format!("/cli/paste/{paste_id}"), &body, None)
                .await
            {
                Ok(resp) => {
                    print_message(ctx, &resp);
                    Ok(EXIT_OK)
                }
                Err(CliClientError::Http {
                    status: 404,
                    has_server_message: false,
                    ..
                }) => {
                    eprintln!(
                        "Error: the running CrossPaste app does not support editing pastes in place; please update the app."
                    );
                    Ok(EXIT_ERROR)
                }
                Err(err) => Err(err),
            }
        }
    })
    .await
}
