//! Every command, flag and help text. `malote help --json` is generated from these, and a test
//! runs each example through the parser, so the help cannot go out of date.

use clap::{ArgGroup, Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "malote",
    version,
    about = "Back up Gmail to your own computer and search it offline.",
    long_about = "Back up Gmail to your own computer and search it offline.\n\n\
        malote only reads your mailbox: it has no code to send, change or delete mail.\n\
        Everything except 'auth login' and 'sync' works offline.",
    disable_help_subcommand = true,
    after_help = "Start here:\n  malote auth login\n  malote sync\n  malote search 'from:amazon invoice'\n\n\
        Agents: run 'malote help --json' for every command, flag, example and exit code.\n\
        Data goes to stdout and messages to stderr. Exit codes: 0 ok, 1 failed, 2 usage, 3 auth,\n\
        4 not found, 5 sync incomplete."
)]
pub struct Cli {
    /// Folder that holds the mail [default: MALOTE_DIR, or ~/malote]
    #[arg(long, global = true, value_name = "DIR")]
    pub vault: Option<PathBuf>,
    /// Print JSON instead of text. Errors become JSON on stderr
    #[arg(long, global = true)]
    pub json: bool,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Args)]
pub struct Last {
    /// Only the last 12h, 30d, 2w, 3m or 1y
    #[arg(long, value_name = "AGE", value_parser = crate::query::age)]
    pub last: Option<i64>,
}

#[derive(Subcommand)]
pub enum Command {
    /// Log in, log out, or check the login
    #[command(subcommand)]
    Auth(Auth),

    /// Download new mail
    #[command(
        long_about = "Download new mail. Only what is missing is downloaded, newest first.\n\n\
            Run it daily. A big mailbox takes several runs: exit code 5 means run it again.\n\
            Mail you delete in Gmail stays in the vault. Spam and Trash are not downloaded.",
        after_help = "Examples:\n  malote sync\n  malote sync --gmail-query 'newer_than:7d'\n  malote sync --refresh-labels\n\n\
            JSON: {matching, saved, failed, bytes, complete, total_in_vault}"
    )]
    Sync {
        /// Only mail matching this search, in Gmail's own search syntax
        #[arg(long, value_name = "SEARCH")]
        gmail_query: Option<String>,
        /// Stop after about this many MB, to stay under Gmail's daily limit
        #[arg(long, default_value_t = 2000, value_name = "MB")]
        max_mb: u32,
        /// Also update the labels of mail that is already saved
        #[arg(long)]
        refresh_labels: bool,
    },

    /// Find messages in the vault, offline
    #[command(
        long_about = "Find messages in the vault, offline. Newest first.\n\n\
            Put the whole query in single quotes:\n\
            \x20 invoice paid            both words, anywhere in the message\n\
            \x20 \"wire transfer\"         exact phrase\n\
            \x20 invoic*                 words that start with invoic\n\
            \x20 from:amazon             a field; see 'malote fields' for all of them\n\
            \x20 from:*@x.com            * matches anything inside a field\n\
            \x20 -label:promotions       exclude\n\
            \x20 (a OR b) c              OR and AND must be upper case\n\
            \x20 size:>5mb  date:2026-03  date:[2026-01-01 TO 2026-03-31]\n\n\
            Upper and lower case, and accents, make no difference.",
        after_help = "Examples:\n  malote search 'from:amazon invoice' --last 30d\n  malote search 'label:work -from:*noreply* has:attachment'\n  \
            malote search '(from:bank OR from:nubank) \"wire transfer\"' --json\n  malote search 'size:>5mb date:2026' --explain\n\n\
            JSON: {query, understood_as, count, more, untrusted, messages: [{id, thread_id, date, from, to, subject, labels, attachments, size, path, preview}]}"
    )]
    Search {
        /// What to look for. Empty means every message
        #[arg(default_value = "", allow_hyphen_values = true)]
        query: String,
        #[command(flatten)]
        last: Last,
        /// Most messages to return
        #[arg(long, default_value_t = 50, value_name = "N")]
        limit: u32,
        /// Skip this many, to read the next page
        #[arg(long, default_value_t = 0, value_name = "N")]
        offset: u32,
        /// Show how the query was understood, without searching
        #[arg(long)]
        explain: bool,
    },

    /// Print one message
    #[command(after_help = "Examples:\n  malote show 1850000000000000001\n  malote show 1850000000000000001 --json --max-chars 4000\n  \
        malote show 1850000000000000001 --save-attachments ./files\n\n\
        JSON: {untrusted, message: {id, thread_id, date, from, to, cc, subject, labels, attachments, size, path, body, body_truncated, saved_files}}")]
    Show {
        /// Message id, from 'malote search'
        id: i64,
        /// Cut the body after this many characters
        #[arg(long, value_name = "N")]
        max_chars: Option<usize>,
        /// Save the attachments into this folder
        #[arg(long, value_name = "DIR")]
        save_attachments: Option<PathBuf>,
    },

    /// Count messages, by sender, label or over time
    #[command(
        group = ArgGroup::new("group").args(["by", "over"]),
        after_help = "Examples:\n  malote stats\n  malote stats 'label:receipts' --by from --top 10\n  malote stats 'from:github' --over week --last 3m\n\n\
        A message with two labels or recipients is counted once for each.\n\
        JSON: {query, count, bytes, grouped_by, groups: [{key, count, bytes}]}"
    )]
    Stats {
        /// Which messages to count, in the same syntax as 'malote search'
        #[arg(default_value = "", allow_hyphen_values = true)]
        query: String,
        #[command(flatten)]
        last: Last,
        /// Group by a field, largest first
        #[arg(long, value_enum)]
        by: Option<By>,
        /// Group by time, oldest first
        #[arg(long, value_enum)]
        over: Option<Over>,
        /// Most groups to show with --by
        #[arg(long, default_value_t = 10, value_name = "N")]
        top: u32,
    },

    /// Run a read-only SQL query on the vault
    #[command(after_help = "Examples:\n  malote query \"SELECT date, from_email, subject FROM emails ORDER BY date DESC LIMIT 5\"\n  \
        malote query \"SELECT from_email, count(*) FROM messages GROUP BY 1 ORDER BY 2 DESC\" --json\n\n\
        See 'malote schema' for the tables. Only one SELECT is allowed, and nothing can be changed.\n\
        JSON: {columns, rows, more, untrusted}. Integers too big for JavaScript, such as ids, are strings.")]
    Query {
        /// One SELECT statement, in SQLite's dialect
        #[arg(allow_hyphen_values = true)]
        sql: String,
        /// Most rows to return
        #[arg(long, default_value_t = 100, value_name = "N")]
        limit: usize,
        /// Give up after this many seconds
        #[arg(long, default_value_t = 10, value_name = "SECONDS")]
        timeout: u64,
    },

    /// Show the database tables, for 'malote query'
    #[command(after_help = "Examples:\n  malote schema\n\nJSON: {sql}")]
    Schema,

    /// List the fields that search and stats understand
    #[command(after_help = "Examples:\n  malote fields\n  malote fields --json\n\nJSON: {fields: [{name, kind, help, examples}]}")]
    Fields,

    /// Write matching messages to an mbox file, for other mail apps
    #[command(after_help = "Examples:\n  malote export work.mbox 'label:work'\n  malote export all.mbox\n\nJSON: {file, count}")]
    Export {
        /// File to create. It must not exist yet
        file: PathBuf,
        /// Which messages, in the same syntax as 'malote search'
        #[arg(default_value = "", allow_hyphen_values = true)]
        query: String,
        #[command(flatten)]
        last: Last,
    },

    /// Copy the vault to another folder or drive
    #[command(after_help = "Examples:\n  malote backup /Volumes/USB/mail\n\n\
        Only new and changed files are copied, and nothing is ever deleted from the copy.\n\
        The copy is a normal vault: malote --vault /Volumes/USB/mail search ...\nJSON: {folder, copied}")]
    Backup {
        /// Destination folder. Its parent must exist
        folder: PathBuf,
    },

    /// Rebuild the index from the saved files, offline
    #[command(after_help = "Examples:\n  malote reindex\n\n\
        Use it if vault.db is lost or damaged, or after deleting message files by hand.\nJSON: {count}")]
    Reindex,

    /// Explain a command. With --json, describe all of them for an agent
    #[command(after_help = "Examples:\n  malote help search\n  malote help --json\n\nJSON: {name, version, exit_codes, environment, global_flags, commands}")]
    Help {
        /// Command to explain, for example: auth login
        command: Vec<String>,
    },
}

#[derive(Subcommand)]
pub enum Auth {
    /// Check an app password with Gmail and save it in the Keychain
    #[command(
        long_about = "Check an app password with Gmail and save it in the macOS Keychain.\n\n\
            2-Step Verification does not get in the way: it is what lets you create an app password,\n\
            and Gmail never asks for a code after that.\n\
            1. Open https://myaccount.google.com/apppasswords and create one named malote\n\
            2. Run this command and paste the 16 letters. They are not shown while you paste",
        after_help = "Examples:\n  malote auth login me@gmail.com\n  malote auth login me@gmail.com --password-stdin\n\n\
            This is the only command that asks questions.\nJSON: {account, stored_in}"
    )]
    Login {
        /// Gmail address. Asked for if missing
        email: Option<String>,
        /// Read the app password from standard input, for scripts and password managers
        #[arg(long, requires = "email")]
        password_stdin: bool,
    },
    /// Show which account is set up
    #[command(after_help = "Examples:\n  malote auth status\n  malote auth status --check\n\nJSON: {account, password_in, checked}")]
    Status {
        /// Also log in to Gmail to see if the password still works
        #[arg(long)]
        check: bool,
    },
    /// Remove the password from the Keychain. Saved mail is kept
    #[command(after_help = "Examples:\n  malote auth logout\n\nJSON: {account, removed}")]
    Logout,
}

#[derive(ValueEnum, Clone, Copy, Debug)]
pub enum By {
    From,
    Domain,
    To,
    Label,
}

#[derive(ValueEnum, Clone, Copy, Debug)]
pub enum Over {
    Day,
    Week,
    Month,
    Year,
}
