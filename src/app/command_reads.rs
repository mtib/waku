//! Which files a shell command reads.
//!
//! Agents mostly read text through the shell (`tail -50 run.log`, `sed -n
//! 1,80p notes.md`), so the command line is the only record of it. This is a
//! deliberately small reading of shell syntax: it follows `cd`, plain variables
//! and pipelines, and leaves out anything that would need running the command
//! (globs, substitutions, loops). The result is a list of candidates; callers
//! drop the ones that are not files.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Nested `$(…)` beyond this is not worth following.
const MAX_DEPTH: usize = 4;

pub(super) fn files_read_by_command(
    command: &str,
    working_directory: &Path,
    home: Option<&Path>,
) -> Vec<PathBuf> {
    let mut shell = Shell {
        directory: Some(working_directory.to_path_buf()),
        variables: home
            .map(|home| ("HOME".to_owned(), home.to_string_lossy().into_owned()))
            .into_iter()
            .collect(),
        files: Vec::new(),
    };
    shell.run(command, 0);
    shell.files
}

#[derive(Default)]
struct Word {
    text: String,
    started: bool,
    /// Holds a glob, an unknown variable or a substitution.
    dynamic: bool,
    /// Any part was quoted, so a leading `~` or `NAME=` is literal text.
    quoted: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Redirect {
    None,
    Input,
    /// The next word is an output file or a here-string.
    Skip,
    Heredoc {
        strip_tabs: bool,
    },
}

struct Shell {
    /// `None` after a `cd` to somewhere unknown.
    directory: Option<PathBuf>,
    variables: HashMap<String, String>,
    files: Vec<PathBuf>,
}

impl Shell {
    fn run(&mut self, source: &str, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        let chars: Vec<char> = source.chars().collect();
        let mut index = 0;
        let mut words: Vec<Word> = Vec::new();
        let mut word = Word::default();
        let mut redirect = Redirect::None;
        let mut heredocs: Vec<(String, bool)> = Vec::new();
        let mut subshells: Vec<Option<PathBuf>> = Vec::new();

        while index < chars.len() {
            let char = chars[index];
            let next = chars.get(index + 1).copied();
            match char {
                '\\' => {
                    if let Some(next) = next
                        && next != '\n'
                    {
                        word.text.push(next);
                        word.started = true;
                        word.quoted = true;
                    }
                    index += 2;
                }
                '\'' => {
                    word.started = true;
                    word.quoted = true;
                    index += 1;
                    while index < chars.len() && chars[index] != '\'' {
                        word.text.push(chars[index]);
                        index += 1;
                    }
                    index += 1;
                }
                '"' => {
                    word.started = true;
                    word.quoted = true;
                    index += 1;
                    while index < chars.len() && chars[index] != '"' {
                        match chars[index] {
                            '\\' if index + 1 < chars.len() => {
                                word.text.push(chars[index + 1]);
                                index += 2;
                            }
                            '$' | '`' => index = self.expand(&chars, index, &mut word, depth),
                            char => {
                                word.text.push(char);
                                index += 1;
                            }
                        }
                    }
                    index += 1;
                }
                '$' | '`' => index = self.expand(&chars, index, &mut word, depth),
                '#' if !word.started => {
                    while index < chars.len() && chars[index] != '\n' {
                        index += 1;
                    }
                }
                ' ' | '\t' | '\r' => {
                    self.finish_word(&mut word, &mut words, &mut redirect, &mut heredocs);
                    index += 1;
                }
                '<' | '>' => {
                    // A file descriptor number belongs to the redirection.
                    if word.started && word.text.chars().all(|char| char.is_ascii_digit()) {
                        word = Word::default();
                    }
                    self.finish_word(&mut word, &mut words, &mut redirect, &mut heredocs);
                    let rest = &chars[index..];
                    if rest.starts_with(&['<', '<', '<']) {
                        redirect = Redirect::Skip;
                        index += 3;
                    } else if rest.starts_with(&['<', '<']) {
                        let strip_tabs = rest.get(2) == Some(&'-');
                        redirect = Redirect::Heredoc { strip_tabs };
                        index += if strip_tabs { 3 } else { 2 };
                    } else if next == Some('(') {
                        // Process substitution: its commands are read as a
                        // subshell when the parenthesis comes up.
                        index += 1;
                    } else {
                        redirect = if char == '<' {
                            Redirect::Input
                        } else {
                            Redirect::Skip
                        };
                        index += 1;
                        while matches!(chars.get(index), Some('>' | '&' | '|')) {
                            index += 1;
                        }
                    }
                }
                '&' if next == Some('>') => index += 1,
                '\n' | ';' | '|' | '&' | '(' | ')' => {
                    self.finish_word(&mut word, &mut words, &mut redirect, &mut heredocs);
                    redirect = Redirect::None;
                    self.finish_command(&mut words);
                    match char {
                        '(' => subshells.push(self.directory.clone()),
                        ')' => {
                            if let Some(directory) = subshells.pop() {
                                self.directory = directory;
                            }
                        }
                        _ => {}
                    }
                    index += 1;
                    if char == '\n' {
                        for (delimiter, strip_tabs) in heredocs.drain(..) {
                            index = skip_heredoc(&chars, index, &delimiter, strip_tabs);
                        }
                    }
                }
                char => {
                    if matches!(char, '*' | '?' | '[') {
                        word.dynamic = true;
                    }
                    word.text.push(char);
                    word.started = true;
                    index += 1;
                }
            }
        }
        self.finish_word(&mut word, &mut words, &mut redirect, &mut heredocs);
        self.finish_command(&mut words);
    }

    /// Handles the `$…` or backquote at `index` and returns the index after it.
    fn expand(&mut self, chars: &[char], index: usize, word: &mut Word, depth: usize) -> usize {
        word.started = true;
        if chars[index] == '`' {
            let end = (index + 1..chars.len())
                .find(|end| chars[*end] == '`')
                .unwrap_or(chars.len());
            let inner: String = chars[index + 1..end].iter().collect();
            self.run_nested(&inner, depth);
            word.dynamic = true;
            return end + 1;
        }
        match chars.get(index + 1) {
            Some('(') => {
                let end = closing_parenthesis(chars, index + 1);
                let inner: String = chars[index + 2..end].iter().collect();
                // `$((…))` is arithmetic, not a command.
                if !inner.starts_with('(') {
                    self.run_nested(&inner, depth);
                }
                word.dynamic = true;
                end + 1
            }
            Some('{') => {
                let end = (index + 2..chars.len())
                    .find(|end| chars[*end] == '}')
                    .unwrap_or(chars.len());
                let name: String = chars[index + 2..end].iter().collect();
                self.push_variable(&name, word);
                end + 1
            }
            Some(char) if char.is_ascii_alphabetic() || *char == '_' => {
                let end = (index + 1..chars.len())
                    .find(|end| !(chars[*end].is_ascii_alphanumeric() || chars[*end] == '_'))
                    .unwrap_or(chars.len());
                let name: String = chars[index + 1..end].iter().collect();
                self.push_variable(&name, word);
                end
            }
            _ => {
                word.text.push('$');
                word.dynamic = true;
                index + 1
            }
        }
    }

    fn push_variable(&self, name: &str, word: &mut Word) {
        match self.variables.get(name) {
            Some(value) => word.text.push_str(value),
            None => word.dynamic = true,
        }
    }

    /// A substitution runs in its own shell: what it reads counts, where it
    /// changes to does not.
    fn run_nested(&mut self, source: &str, depth: usize) {
        let directory = self.directory.clone();
        self.run(source, depth + 1);
        self.directory = directory;
    }

    fn finish_word(
        &mut self,
        word: &mut Word,
        words: &mut Vec<Word>,
        redirect: &mut Redirect,
        heredocs: &mut Vec<(String, bool)>,
    ) {
        if !word.started {
            return;
        }
        let word = std::mem::take(word);
        match std::mem::replace(redirect, Redirect::None) {
            Redirect::None => words.push(word),
            Redirect::Input => self.read(&word),
            Redirect::Skip => {}
            Redirect::Heredoc { strip_tabs } => heredocs.push((word.text, strip_tabs)),
        }
    }

    fn finish_command(&mut self, words: &mut Vec<Word>) {
        let words = std::mem::take(words);
        let mut words = words.as_slice();
        let mut assignments = Vec::new();
        while let Some(first) = words.first() {
            if let Some((name, value)) = assignment(first) {
                assignments.push((name, (!first.dynamic).then_some(value)));
            } else if !matches!(
                first.text.as_str(),
                "do" | "then"
                    | "else"
                    | "if"
                    | "elif"
                    | "while"
                    | "until"
                    | "!"
                    | "{"
                    | "time"
                    | "sudo"
                    | "command"
                    | "nohup"
                    | "env"
                    | "export"
                    | "local"
            ) {
                break;
            }
            words = &words[1..];
        }
        let Some((program, arguments)) = words.split_first() else {
            // Only a bare assignment outlives its own command.
            for (name, value) in assignments {
                match value {
                    Some(value) => self.variables.insert(name, value),
                    None => self.variables.remove(&name),
                };
            }
            return;
        };
        let program = program.text.rsplit('/').next().unwrap_or_default();
        match program {
            "cd" | "pushd" => {
                let target = arguments.iter().find(|word| !word.text.starts_with('-'));
                self.directory = target.and_then(|word| self.locate(word));
            }
            // `timeout 20 tail -f run.log`: the wrapped command starts after
            // the first word that is neither a flag nor a duration.
            "timeout" | "nice" | "stdbuf" | "taskset" => {
                let start = arguments.iter().position(|word| {
                    !word.text.starts_with('-')
                        && !word.text.starts_with(|char: char| char.is_ascii_digit())
                });
                if let Some(start) = start {
                    self.read_arguments(&arguments[start].text, &arguments[start + 1..]);
                }
            }
            program => self.read_arguments(program, arguments),
        }
    }

    fn read_arguments(&mut self, program: &str, arguments: &[Word]) {
        // How many operands come before the files: a pattern or a script,
        // whether bare or behind `-e`.
        let skipped = match program {
            "cat" | "head" | "tail" | "less" | "more" | "bat" | "batcat" | "nl" | "tac"
            | "zcat" | "xxd" | "hexdump" | "strings" | "diff" | "pdftotext" => 0,
            // Editing in place is a change, not a read.
            "sed"
                if arguments.iter().any(|word| {
                    word.text.starts_with("-i") || word.text.starts_with("--in-place")
                }) =>
            {
                return;
            }
            "grep" | "egrep" | "fgrep" | "zgrep" | "rg" | "sed" | "awk" | "gawk" | "mawk"
            | "jq" | "yq" => 1,
            _ => return,
        };
        let operands = arguments
            .iter()
            .filter(|word| !word.text.starts_with('-'))
            .skip(skipped);
        for word in operands {
            self.read(word);
        }
    }

    fn read(&mut self, word: &Word) {
        if let Some(path) = self.locate(word)
            && !["/proc", "/sys", "/dev"]
                .iter()
                .any(|root| path.starts_with(root))
            && !self.files.contains(&path)
        {
            self.files.push(path);
        }
    }

    fn locate(&self, word: &Word) -> Option<PathBuf> {
        if word.dynamic || word.text.is_empty() {
            return None;
        }
        let home = || self.variables.get("HOME").map(PathBuf::from);
        if !word.quoted && word.text == "~" {
            return home();
        }
        if !word.quoted
            && let Some(rest) = word.text.strip_prefix("~/")
        {
            return Some(super::right_panel::normalized_path(&home()?.join(rest)));
        }
        let path = Path::new(&word.text);
        let path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.directory.as_ref()?.join(path)
        };
        Some(super::right_panel::normalized_path(&path))
    }
}

fn assignment(word: &Word) -> Option<(String, String)> {
    let (name, value) = word.text.split_once('=')?;
    let mut chars = name.chars();
    (chars
        .next()
        .is_some_and(|char| char.is_ascii_alphabetic() || char == '_')
        && chars.all(|char| char.is_ascii_alphanumeric() || char == '_'))
    .then(|| (name.to_owned(), value.to_owned()))
}

fn closing_parenthesis(chars: &[char], open: usize) -> usize {
    let mut depth = 0usize;
    let mut quote = None;
    for (index, char) in chars.iter().enumerate().skip(open) {
        match (quote, char) {
            (Some(open), char) if open == *char => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(*char),
            (None, '(') => depth += 1,
            (None, ')') => {
                depth -= 1;
                if depth == 0 {
                    return index;
                }
            }
            _ => {}
        }
    }
    chars.len()
}

/// The index just after the here-document whose body starts at `index`.
fn skip_heredoc(chars: &[char], mut index: usize, delimiter: &str, strip_tabs: bool) -> usize {
    while index < chars.len() {
        let end = (index..chars.len())
            .find(|end| chars[*end] == '\n')
            .unwrap_or(chars.len());
        let line: String = chars[index..end].iter().collect();
        index = (end + 1).min(chars.len());
        let line = if strip_tabs {
            line.trim_start_matches('\t')
        } else {
            &line
        };
        if line == delimiter {
            break;
        }
    }
    index
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reads(command: &str) -> Vec<String> {
        files_read_by_command(command, Path::new("/work"), Some(Path::new("/home/me")))
            .into_iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn finds_files_of_plain_readers() {
        assert_eq!(reads("cat a.md /tmp/b.log"), ["/work/a.md", "/tmp/b.log"]);
        assert_eq!(
            reads("cat 'my file.txt' ~/n.md"),
            ["/work/my file.txt", "/home/me/n.md"]
        );
        assert_eq!(reads("sed -n '1,20p' ../x.rs"), ["/x.rs"]);
        assert_eq!(reads("grep -n 'a|b' run.log | head"), ["/work/run.log"]);
        assert_eq!(reads("grep -e one run.log"), ["/work/run.log"]);
        assert_eq!(reads("timeout 5 tail -f run.log"), ["/work/run.log"]);
        assert_eq!(reads("wc -l < in.csv"), ["/work/in.csv"]);
    }

    #[test]
    fn follows_directories_and_variables() {
        assert_eq!(
            reads("cd /srv && cat a; (cd logs; cat b); cat c"),
            ["/srv/a", "/srv/logs/b", "/srv/c"]
        );
        assert_eq!(
            reads("D=/tmp/x\ncat $D/a \"${D}/b\""),
            ["/tmp/x/a", "/tmp/x/b"]
        );
        assert_eq!(reads("echo \"$(cat inner.txt)\""), ["/work/inner.txt"]);
        assert_eq!(reads("cd \"$UNKNOWN\" && cat a"), Vec::<String>::new());
    }

    #[test]
    fn leaves_out_what_is_not_read() {
        for command in [
            "cat > out.txt <<'EOF'\ncat inside.txt\nEOF",
            "sed -i 's/a/b/' x.rs",
            "ssh host 'cat /etc/hosts'",
            "ssh host cat /etc/hosts",
            "cat *.log",
            "cat $MISSING",
            "cat /proc/loadavg",
            "echo cat a.txt # cat b.txt",
            "ls -la a.txt",
        ] {
            assert_eq!(reads(command), Vec::<String>::new(), "{command}");
        }
        assert_eq!(
            reads("cat <<EOF > o\ncat x\nEOF\ncat after.txt 2>/dev/null"),
            ["/work/after.txt"]
        );
        assert_eq!(reads("cat a.txt > copy.txt 2>&1"), ["/work/a.txt"]);
        assert_eq!(reads("cat a.txt &> copy.txt"), ["/work/a.txt"]);
    }

    #[test]
    fn survives_broken_input() {
        for command in [
            "cat 'a", "cat \"$(", "cat ${", "cat `", "cat \\", "<<", ")", "a $((",
        ] {
            reads(command);
        }
    }
}
