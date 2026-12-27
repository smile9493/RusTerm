use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, SftpHandle, SftpString, Status,
    StatusCode, Version,
};

pub fn virtual_to_local(root: &Path, vpath: &str) -> PathBuf {
    let clean = vpath.trim_start_matches('/');
    let mut out = root.to_path_buf();
    for part in Path::new(clean).components() {
        if let std::path::Component::Normal(seg) = part {
            out.push(seg);
        }
    }
    out
}

fn io_status(e: &std::io::Error) -> russh_sftp::server::StatusReply {
    let code = match e.kind() {
        std::io::ErrorKind::NotFound => StatusCode::NoSuchFile,
        std::io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    };
    russh_sftp::server::StatusReply::new(code).with_message(e.to_string())
}

fn ok_status(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: String::new(),
        language_tag: "en-US".into(),
    }
}

fn meta_attrs(local: &Path) -> FileAttributes {
    let meta = std::fs::metadata(local).ok();
    let mut attrs = meta.as_ref().map(FileAttributes::from).unwrap_or_default();
    attrs.permissions = if meta.as_ref().is_some_and(|m| m.is_dir()) {
        Some(0o040755)
    } else {
        Some(0o100644)
    };
    attrs
}

pub struct SandboxSftp {
    root: PathBuf,
    dir_offsets: HashMap<Vec<u8>, usize>,
}

impl SandboxSftp {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            dir_offsets: HashMap::new(),
        }
    }

    fn resolve_handle(&self, bytes: &[u8]) -> Result<PathBuf, russh_sftp::server::StatusReply> {
        let raw = String::from_utf8_lossy(bytes);
        if let Some(rest) = raw.strip_prefix("f:") {
            return Ok(PathBuf::from(rest));
        }
        Err(StatusCode::Failure.into())
    }
}

impl russh_sftp::server::Handler for SandboxSftp {
    type Error = russh_sftp::server::StatusReply;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported.into()
    }

    async fn init(
        &mut self,
        _version: u32,
        _extensions: HashMap<String, String>,
    ) -> Result<Version, Self::Error> {
        Ok(Version::new())
    }

    async fn realpath(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        let local = virtual_to_local(&self.root, &path);
        let rel = local.strip_prefix(&self.root).unwrap_or(&local);
        let norm = rel.to_string_lossy().replace('\\', "/");
        let vp = if norm.is_empty() || norm == "." {
            "/".into()
        } else {
            format!("/{norm}")
        };
        Ok(Name {
            id,
            files: vec![File::new(vp, FileAttributes::dummy())],
        })
    }

    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, Self::Error> {
        let local = virtual_to_local(&self.root, &path);
        if !local.is_dir() {
            return Err(StatusCode::NoSuchFile.into());
        }
        let h: Vec<u8> = format!("dir:{path}").into_bytes();
        self.dir_offsets.insert(h.clone(), 0);
        Ok(Handle {
            id,
            handle: h.into(),
        })
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, Self::Error> {
        let key = handle.as_bytes().to_vec();
        let raw = String::from_utf8_lossy(&key).to_string();
        let Some(vdir) = raw.strip_prefix("dir:") else {
            return Err(StatusCode::Eof.into());
        };
        let local = virtual_to_local(&self.root, vdir);
        let rd = std::fs::read_dir(&local).map_err(|e| io_status(&e))?;
        let mut entries: Vec<File> = rd
            .flatten()
            .filter(|e| {
                let n = e.file_name();
                n != "." && n != ".."
            })
            .map(|e| {
                let n = e.file_name().to_string_lossy().to_string();
                File::new(n, meta_attrs(&e.path()))
            })
            .collect();
        entries.sort_by(|a, b| a.filename.cmp(&b.filename));
        let offset = self.dir_offsets.entry(key).or_insert(0);
        if *offset >= entries.len() {
            return Err(StatusCode::Eof.into());
        }
        let end = (*offset + 32).min(entries.len());
        let slice = entries[*offset..end].to_vec();
        *offset = end;
        Ok(Name { id, files: slice })
    }

    async fn open(
        &mut self,
        id: u32,
        filename: SftpString,
        pflags: OpenFlags,
        _attrs: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let local = virtual_to_local(&self.root, &filename);
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true)
            .write(true)
            .create(pflags.contains(OpenFlags::CREATE))
            .truncate(pflags.contains(OpenFlags::TRUNCATE));
        if pflags.contains(OpenFlags::TRUNCATE) {
            opts.truncate(true);
        }
        opts.open(&local).map_err(|e| io_status(&e))?;
        let h = format!("f:{}", local.to_string_lossy().replace('\\', "/")).into_bytes();
        Ok(Handle {
            id,
            handle: h.into(),
        })
    }

    async fn close(&mut self, id: u32, _handle: SftpHandle) -> Result<Status, Self::Error> {
        Ok(ok_status(id))
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        let p = self.resolve_handle(handle.as_bytes())?;
        let mut f = std::fs::File::open(&p).map_err(|e| io_status(&e))?;
        f.seek(SeekFrom::Start(offset)).map_err(|e| io_status(&e))?;
        let mut buf = vec![0u8; len.min(512 * 1024) as usize];
        let n = f.read(&mut buf).map_err(|e| io_status(&e))?;
        if n == 0 {
            return Err(StatusCode::Eof.into());
        }
        buf.truncate(n);
        Ok(Data { id, data: buf })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        let p = self.resolve_handle(handle.as_bytes())?;
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&p)
            .map_err(|e| io_status(&e))?;
        f.seek(SeekFrom::Start(offset)).map_err(|e| io_status(&e))?;
        f.write_all(&data).map_err(|e| io_status(&e))?;
        Ok(ok_status(id))
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let local = virtual_to_local(&self.root, &path);
        if !local.exists() {
            return Err(StatusCode::NoSuchFile.into());
        }
        Ok(Attrs {
            id,
            attrs: meta_attrs(&local),
        })
    }

    async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        self.lstat(id, path).await
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
        let p = self.resolve_handle(handle.as_bytes())?;
        if !p.exists() {
            return Err(StatusCode::NoSuchFile.into());
        }
        Ok(Attrs {
            id,
            attrs: meta_attrs(&p),
        })
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: SftpString,
        _attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        let local = virtual_to_local(&self.root, &path);
        if local.exists() {
            return Err(StatusCode::Failure.with_message("already exists"));
        }
        std::fs::create_dir_all(&local).map_err(|e| io_status(&e))?;
        Ok(ok_status(id))
    }

    async fn rmdir(&mut self, id: u32, path: SftpString) -> Result<Status, Self::Error> {
        std::fs::remove_dir(virtual_to_local(&self.root, &path)).map_err(|e| io_status(&e))?;
        Ok(ok_status(id))
    }

    async fn remove(&mut self, id: u32, filename: SftpString) -> Result<Status, Self::Error> {
        std::fs::remove_file(virtual_to_local(&self.root, &filename)).map_err(|e| io_status(&e))?;
        Ok(ok_status(id))
    }

    async fn rename(
        &mut self,
        id: u32,
        oldpath: SftpString,
        newpath: SftpString,
    ) -> Result<Status, Self::Error> {
        std::fs::rename(
            virtual_to_local(&self.root, &oldpath),
            virtual_to_local(&self.root, &newpath),
        )
        .map_err(|e| io_status(&e))?;
        Ok(ok_status(id))
    }

    async fn setstat(
        &mut self,
        id: u32,
        _path: SftpString,
        _attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        Ok(ok_status(id))
    }

    async fn fsetstat(
        &mut self,
        id: u32,
        _handle: SftpHandle,
        _attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        Ok(ok_status(id))
    }
}
