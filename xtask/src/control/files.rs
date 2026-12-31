//! A cell's own files read by the host (change `add-web-chat`, design D8).

use super::*;
use rhizo_control::Error;

/// Specs `control-plane`, "The files of a cell, read by the host" and
/// "Reading files counts as a save": a file of 100 KiB in two requests, the
/// second from a scope that may save; one that may not is refused, and the
/// audit log has both reads.
pub(super) fn are_read(state: &Path, ok: &dyn Fn(&[&str]) -> Result<String>) -> Result {
    let data: Vec<u8> = (0..100 << 10).map(|i| (i % 251) as u8).collect();
    let on_host = state.join("read-files-in");
    std::fs::write(&on_host, &data).map_err(|e| e.to_string())?;
    let given = format!("/work/data=@{}", on_host.display());
    let cell = cell_in(&ok(&["run", "idle", "--detach", "--file", &given])?)?;
    let mut operator = UnixStream::connect(socket_in(state)).map_err(|e| e.to_string())?;
    let mut ask = |id, request: &Request| -> Result<Message> {
        let sent = operator.write_all(&request.encode(id));
        sent.map_err(|e| e.to_string())?;
        read_reply(&mut operator, id)
    };
    let scoped = |save, request| Request::Scoped {
        root: cell,
        save,
        request: Box::new(request),
    };
    let read = |at| Request::ReadFile {
        cell,
        path: b"/work/data".to_vec(),
        at,
        len: u32::MAX,
    };
    let listed = ask(
        1,
        &Request::Files {
            cell,
            path: b"/work".to_vec(),
            after: Vec::new(),
        },
    )?;
    let row = rhizo_control::FileInfo {
        name: b"data".to_vec(),
        kind: rhizo_control::FileKind::File(data.len() as u64),
    };
    let rows = vec![row];
    if !matches!(&listed, Message::Done { body, .. } if *body == Body::Files { rows, more: false })
    {
        return Err(format!("/work holds one file: {listed:?}"));
    }
    let mut got = Vec::new();
    for (id, request) in [
        (2, read(0)),
        (3, scoped(true, read(rhizo_control::MAX_READ as u64))),
    ] {
        match ask(id, &request)? {
            Message::Done {
                body: Body::File { size, data: part },
                ..
            } if size == data.len() as u64 => got.extend(part),
            other => return Err(format!("part {id} of the file: {other:?}")),
        }
    }
    if got != data {
        return Err(format!("{} bytes read are not those written", got.len()));
    }
    match ask(4, &scoped(false, read(0)))? {
        Message::Failed {
            error: Error::Denied,
            ..
        } => {}
        other => return Err(format!("a scope that may not save: {other:?}")),
    }
    let wanted = [
        "the host read files".to_string(),
        format!("the host read files, scoped to cell {cell}"),
        format!("read file cell {cell}, scoped to cell {cell}: this scope may not save"),
    ];
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let log = ok(&["audit", "tail"])?;
        if wanted.iter().all(|w| log.contains(w)) {
            break;
        }
        if Instant::now() > deadline {
            return Err(format!("the audit log lacks one of {wanted:?}: {log}"));
        }
        thread::sleep(Duration::from_millis(20));
    }
    let id = cell.to_string();
    ok(&["kill", &id])?;
    ok(&["kill", &id])?; // forget it
    let _ = std::fs::remove_file(&on_host);
    Ok(())
}
