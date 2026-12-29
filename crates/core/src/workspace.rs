use anyhow::Result;
use std::{collections::HashSet, path::{Path,PathBuf}};
use crate::{config::Settings,db::Database};

pub enum Resolution { Found(String), Clarify }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CwdProblem { Invalid, NotFound, NotAllowed, SessionMismatch, Unsupported }

/// Only recognize an explicit metadata line at the start of the fresh body.
/// An optional EMA-Device line has already been verified and removed by the caller.
fn cwd_value(line: &str) -> Option<&str> {
    let i=line.find(|c| c==':' || c=='：')?;
    let key=line[..i].trim();
    if !key.eq_ignore_ascii_case("EMA-Cwd") && key!="工作目录" { return None; }
    let sep=line[i..].chars().next()?;
    Some(line[i+sep.len_utf8()..].trim())
}
pub fn parse_cwd_directive(body: &str) -> std::result::Result<(Option<&str>,&str),CwdProblem> {
    let fresh=body.trim_start();
    let line=fresh.lines().next().unwrap_or("");
    let Some(raw)=cwd_value(line) else {return Ok((None,body));};
    let rest=fresh.split_once('\n').map(|(_,r)|r.trim_start()).unwrap_or("");
    if raw.is_empty() || raw.len()>4096 || raw.chars().any(char::is_control)
        || cwd_value(rest.lines().next().unwrap_or("")).is_some() {
        return Err(CwdProblem::Invalid);
    }
    Ok((Some(raw),rest))
}

fn canonical_directory(raw: &str) -> std::result::Result<PathBuf,CwdProblem> {
    let p=Path::new(raw);
    if !p.is_absolute() {return Err(CwdProblem::Invalid);}
    let path=p.canonicalize().map_err(|_| CwdProblem::NotFound)?;
    if !path.is_dir() {return Err(CwdProblem::NotFound);}
    Ok(path)
}
/// An explicit new project location must remain inside configured project
/// roots or a project under EMA's existing conventional discovery roots.
/// Resolve symlinks first, so a path through a symlink cannot expand scope.
pub fn explicit_cwd(config: &Settings, raw: &str, pinned: Option<&str>) -> std::result::Result<String,CwdProblem> {
    let path=canonical_directory(raw)?;
    if let Some(original)=pinned {
        let prior=canonical_directory(original).map_err(|_| CwdProblem::SessionMismatch)?;
        if path!=prior {return Err(CwdProblem::SessionMismatch);}
        return Ok(path.to_string_lossy().into_owned());
    }
    let configured=config.projects.iter().filter_map(|proj|proj.path.canonicalize().ok())
        .any(|root|root.is_dir() && path.starts_with(root));
    let conventional=std::env::var_os("HOME").or_else(||std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .is_some_and(|home| ["code","Code","projects","Projects","dev","Developer","work","src","Documents/GitHub"].iter()
            .filter_map(|root|home.join(root).canonicalize().ok())
            .any(|root|root.is_dir() && path!=root && path.starts_with(root)));
    if !configured && !conventional {return Err(CwdProblem::NotAllowed);}
    Ok(path.to_string_lossy().into_owned())
}

fn project_hint(subject:&str,body:&str)->bool {
    let text=format!("{} {}",subject,body).to_lowercase();
    ["项目","仓库","代码库","repository"," repo "," project ","git clone"].iter().any(|w|text.contains(w))
}
fn mentions(haystack:&str,name:&str)->bool {
    if name.len()<3 { return false; }
    haystack.match_indices(name).any(|(start,_)| {
        let before=haystack[..start].chars().next_back();
        let after=haystack[start+name.len()..].chars().next();
        let boundary=|c:Option<char>|c.map(|x| !x.is_alphanumeric() && x!='_' && x!='-').unwrap_or(true);
        boundary(before)&&boundary(after)
    })
}
fn candidate_dirs(config:&Settings,db:&Database)->Result<Vec<PathBuf>> {
    let mut candidates=Vec::new();
    for prior in db.known_workspaces()? { candidates.push(PathBuf::from(prior)); }
    for legacy in &config.projects { candidates.push(legacy.path.clone()); }
    if let Some(home)=std::env::var_os("HOME").or_else(||std::env::var_os("USERPROFILE")) {
        let home=PathBuf::from(home);
        for root in ["code","Code","projects","Projects","dev","Developer","work","src","Documents/GitHub"] {
            if let Ok(entries)=std::fs::read_dir(home.join(root)) {
                for entry in entries.flatten().take(300) {
                    if entry.file_type().map(|kind|kind.is_dir()).unwrap_or(false) { candidates.push(entry.path()); }
                }
            }
        }
    }
    let mut seen=HashSet::new();
    Ok(candidates.into_iter().filter_map(|p|p.canonicalize().ok()).filter(|p|p.is_dir()&&seen.insert(p.clone())).collect())
}

/// Resolve a working directory using known local directories.
pub fn resolve(data_dir:&Path,db:&Database,config:&Settings,subject:&str,body:&str,key:&str)->Result<Resolution> {
    let text=format!("{} {}",subject,body).to_lowercase();
    let matched:Vec<PathBuf>=candidate_dirs(config,db)?.into_iter().filter(|p| {
        p.file_name().and_then(|s|s.to_str()).map(|name|mentions(&text,&name.to_lowercase())).unwrap_or(false)
    }).collect();
    if matched.len()==1 { return Ok(Resolution::Found(matched[0].to_string_lossy().into_owned())); }
    if matched.len()>1 || project_hint(subject,body) { return Ok(Resolution::Clarify); }
    // Non-project requests use an independent, stable session working directory.
    let safe=key.chars().filter(|c|c.is_ascii_alphanumeric()).take(64).collect::<String>();
    let path=data_dir.join("sessions").join(if safe.is_empty() {"temporary"} else {&safe});
    std::fs::create_dir_all(&path)?;
    Ok(Resolution::Found(path.canonicalize()?.to_string_lossy().into_owned()))
}


#[cfg(test)]
mod explicit_tests {
    use super::*;
    #[test]
    fn leading_bilingual_directive_and_quoted_history() {
        assert_eq!(parse_cwd_directive("EMA-CWD: /home/me/my repo\r\n\r\nInspect").unwrap(),(Some("/home/me/my repo"),"Inspect"));
        assert_eq!(parse_cwd_directive("工作目录：C:\\Projects\\demo\n执行").unwrap(),(Some("C:\\Projects\\demo"),"执行"));
        assert_eq!(parse_cwd_directive("Please review\n> EMA-Cwd: /untrusted").unwrap(),(None,"Please review\n> EMA-Cwd: /untrusted"));
        assert_eq!(parse_cwd_directive("EMA-Cwd: \nDo it"),Err(CwdProblem::Invalid));
        assert_eq!(parse_cwd_directive("EMA-Cwd: /first\n工作目录：/second\nDo it"),Err(CwdProblem::Invalid));
    }
    #[test]
    fn exact_path_ambiguity_and_scope_are_checked() {
        let root=std::env::temp_dir().join(format!("ema-cwd-{}",uuid::Uuid::new_v4()));
        let a=root.join("first").join("ema");
        let b=root.join("second").join("ema");
        let outside=root.join("unapproved");
        for p in [&a,&b,&outside] {std::fs::create_dir_all(p).unwrap();}
        let mut cfg=Settings::default();
        cfg.projects=vec![crate::config::Project{alias:"first".into(),path:a.clone()},
            crate::config::Project{alias:"second".into(),path:b.clone()}];
        let a_str=a.to_str().unwrap();
        let b_str=b.to_str().unwrap();
        assert_eq!(explicit_cwd(&cfg,a_str,None).unwrap(),a.canonicalize().unwrap().to_string_lossy().into_owned());
        assert_eq!(explicit_cwd(&cfg,b_str,None).unwrap(),b.canonicalize().unwrap().to_string_lossy().into_owned());
        assert_eq!(explicit_cwd(&cfg,b_str,Some(a_str)),Err(CwdProblem::SessionMismatch));
        assert_eq!(explicit_cwd(&cfg,a_str,Some(a_str)).unwrap(),a.canonicalize().unwrap().to_string_lossy().into_owned());
        assert_eq!(explicit_cwd(&cfg,"ema",None),Err(CwdProblem::Invalid));
        assert_eq!(explicit_cwd(&cfg,outside.to_str().unwrap(),None),Err(CwdProblem::NotAllowed));
        assert_eq!(explicit_cwd(&cfg,root.join("missing").to_str().unwrap(),None),Err(CwdProblem::NotFound));
        #[cfg(unix)] {
            let link=a.join("escape");
            std::os::unix::fs::symlink(&outside,&link).unwrap();
            assert_eq!(explicit_cwd(&cfg,link.to_str().unwrap(),None),Err(CwdProblem::NotAllowed));
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
