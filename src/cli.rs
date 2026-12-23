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
        The saved mail is encrypted with a password you choose.\n\
        Only 'auth login' and 'sync' need the internet. 'inbox' and 'favorite' also use it to look for changes.",
    disable_help_subcommand = true,
    after_help = "Start here:\n  malote auth login\n  malote sync\n  malote search 'from:amazon invoice'\n\n\
        Agents: run 'malote help --json' for every command, flag, example and exit code.\n\
        Data goes to stdout and messages to stderr. Exit codes: 0 ok, 1 failed, 2 usage,\n\
        3 login needed or vault locked, 4 not found, 5 sync incomplete."
)]
pub struct Cli {
    /// Folder that holds the mail [default: MALOTE_DIR, storage_dir from 'malote config', or ~/malote]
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

#[derive(Args)]
pub struct Mailbox {
    /// Only mail that matches, in the same syntax as 'malote search'
    #[arg(default_value = "", allow_hyphen_values = true)]
    pub query: String,
    /// Most messages to print, when it prints a list
    #[arg(long, default_value_t = 50, value_name = "N")]
    pub limit: u32,
    /// Skip this many, to print the next page
    #[arg(long, default_value_t = 0, value_name = "N")]
    pub offset: u32,
}

#[derive(Subcommand)]
pub enum Command {
    /// Log in, log out, or check the login
    #[command(subcommand)]
    Auth(Auth),

    /// Unlock, lock or move the saved mail, or change its password
    #[command(subcommand)]
    Vault(VaultCommand),

    /// Show the settings, or change where the mail is stored
    #[command(
        visible_alias = "configs",
        long_about = "Show the settings, or change where the mail is stored.\n\n\
            They are saved once on this computer, and every command uses them, also the daily sync.\n\
            --vault and MALOTE_DIR win over storage_dir.",
        after_help = "Examples:\n  malote config\n  malote config set storage_dir /Volumes/USB/mail\n\n\
            'from' is default, config, environment or flag.\nJSON: {storage_dir: {value, from, exists}, file}"
    )]
    Config {
        #[command(subcommand)]
        change: Option<ConfigCommand>,
    },

    /// Download new mail
    #[command(
        long_about = "Download new mail. Only what is missing is downloaded, newest first.\n\n\
            Run it daily, or let Homebrew do it: brew services start malote\n\
            A big mailbox takes several runs: exit code 5 means run it again.\n\
            Mail you delete in Gmail stays in the vault, but leaves the inbox. Spam and Trash are not downloaded.",
        after_help = "Examples:\n  malote sync\n  malote sync --gmail-query 'newer_than:7d'\n  malote sync --refresh-labels\n\n\
            JSON: {matching, saved, failed, bytes, complete, total_in_vault}"
    )]
    Sync {
        /// Only mail matching this search, in Gmail's own search syntax
        #[arg(long, value_name = "SEARCH")]
        gmail_query: Option<String>,
        /// Stop after about this many MB, to stay under Gmail's daily limit
        #[arg(long, default_value_t = crate::sync::MAX_MB, value_name = "MB")]
        max_mb: u32,
        /// Also update your own labels on saved mail. The inbox, stars and unread mail are always updated
        #[arg(long)]
        refresh_labels: bool,
    },

    /// Show how many messages are saved and when the last sync was
    #[command(
        long_about = "Show how many messages are saved and when the last sync was.\n\n\
            It works while the vault is locked, and never asks for a password or a touch.\n\
            Syncs limited with --gmail-query do not count.",
        after_help = "Examples:\n  malote status\n  malote status --json\n\n\
            last_result is complete, incomplete, failed or null. A null time means not known.\n\
            JSON: {vault, account, vault_key_in, messages, last_complete_sync, last_attempt, last_result, last_error}"
    )]
    Status,

    /// Read your inbox in the terminal
    #[command(
        long_about = "Read your inbox in the terminal. The arrow keys move, Enter opens an email, and ? shows all keys.\n\n\
            The saved mail shows at once, while malote checks Gmail for changes in the background.\n\
            malote never changes your mailbox: an email that you open here stays unread in Gmail.\n\n\
            With --json, or when the output is not a terminal, it prints a list like 'malote search'\n\
            and does not check Gmail. Unread mail has the label Unread.",
        after_help = "Examples:\n  malote inbox\n  malote inbox 'from:github' --json\n  malote inbox label:unread --json --limit 10\n\n\
            JSON: {query, understood_as, count, more, untrusted, messages: [{id, thread_id, date, from, to, subject, labels, attachments, size, path, preview}]}"
    )]
    Inbox(Mailbox),

    /// Read your starred mail in the terminal
    #[command(
        visible_aliases = ["favorites", "starred"],
        long_about = "Read your starred mail in the terminal. It works like 'malote inbox'.",
        after_help = "Examples:\n  malote favorite\n  malote favorite --json\n\n\
            JSON: {query, understood_as, count, more, untrusted, messages: [{id, thread_id, date, from, to, subject, labels, attachments, size, path, preview}]}"
    )]
    Favorite(Mailbox),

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

    /// Write matching messages to an mbox file or a folder, for other mail apps
    #[command(after_help = "Examples:\n  malote export work.mbox 'label:work'\n  malote export all.mbox\n  malote export ./mail --eml\n\n\
        The exported mail is not encrypted, so that other programs can open it.\n\
        Messages that cannot be opened are left out, and the exit code is then 1.\nJSON: {file, count, skipped}")]
    Export {
        /// File to create, or folder with --eml. It must not exist yet
        file: PathBuf,
        /// Which messages, in the same syntax as 'malote search'
        #[arg(default_value = "", allow_hyphen_values = true)]
        query: String,
        #[command(flatten)]
        last: Last,
        /// Create a folder with one .eml file per message, instead of one mbox file
        #[arg(long)]
        eml: bool,
    },

    /// Copy the vault to another folder or drive
    #[command(after_help = "Examples:\n  malote backup /Volumes/USB/mail\n\n\
        Only new and changed files are copied, and nothing is ever deleted from the copy.\n\
        The copy is a normal vault: malote --vault /Volumes/USB/mail search ...\n\
        It is encrypted too. On another computer, open it with 'vault unlock' and the vault password.\nJSON: {folder, copied}")]
    Backup {
        /// Destination folder. Its parent must exist
        folder: PathBuf,
    },

    /// Rebuild the index from the saved files, offline
    #[command(after_help = "Examples:\n  malote reindex\n\n\
        Use it if vault.db is lost or damaged, or after deleting message files by hand.\n\
        Damaged files are left out, and the exit code is then 1.\nJSON: {count, damaged}")]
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
            2. Run this command and paste the 16 letters. They are not shown while you paste\n\
            3. The first time, choose a vault password. It encrypts the saved mail, and opens your\n\
            \x20  backups on another computer. Nobody can recover it, so keep it in a safe place",
        after_help = "Examples:\n  malote auth login me@gmail.com\n  malote auth login me@gmail.com --password-stdin\n\n\
            Only this command and 'malote vault' ask questions in the terminal, and only 'malote inbox' and\n\
            'malote favorite' wait for keys, never with --json. With Touch ID on, any\n\
            command that reads mail can show its window.\nJSON: {account, stored_in, vault_key_in}"
    )]
    Login {
        /// Gmail address. Asked for if missing
        email: Option<String>,
        /// Read the app password from standard input, for scripts and password managers. The vault
        /// password goes on the second line, if this is the first login
        #[arg(long, requires = "email")]
        password_stdin: bool,
    },
    /// Show which account is set up
    #[command(after_help = "Examples:\n  malote auth status\n  malote auth status --check\n\nJSON: {account, password_in, vault_key_in, checked, vault}")]
    Status {
        /// Also log in to Gmail to see if the password still works
        #[arg(long)]
        check: bool,
    },
    /// Remove the password from the Keychain. Saved mail is kept
    #[command(after_help = "Examples:\n  malote auth logout\n\nJSON: {account, removed}")]
    Logout,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Setting {
    /// Folder that holds the mail
    #[value(name = "storage_dir")]
    StorageDir,
}

#[derive(Subcommand)]
pub enum ConfigCommand {
    /// Change a setting, from now on
    #[command(
        long_about = "Change a setting, from now on.\n\n\
            storage_dir must be a folder that already holds your mail, such as a drive from another\n\
            computer or a backup. Before the first login it can also be a new or empty folder.\n\
            Nothing is copied: 'malote vault move' takes your mail to a new folder and sets this too.",
        after_help = "Examples:\n  malote config set storage_dir /Volumes/USB/mail\n  malote config set storage_dir ~/malote\n\nJSON: {storage_dir, account}"
    )]
    Set {
        /// Which setting
        #[arg(value_enum)]
        name: Setting,
        /// Its new value
        value: PathBuf,
    },
}

#[derive(Subcommand)]
pub enum VaultCommand {
    /// Open the saved mail with its password, and keep the key in the Keychain
    #[command(
        long_about = "Open the saved mail with its password, and keep the key in the Keychain.\n\n\
            Needed once on a new computer, for a backup, or after 'malote vault lock'. After that\n\
            other commands work without the password.",
        after_help = "Examples:\n  malote vault unlock\n  malote vault unlock --password-stdin\n\nJSON: {vault, vault_key_in}"
    )]
    Unlock {
        /// Read the vault password from standard input
        #[arg(long)]
        password_stdin: bool,
    },
    /// Remove the key from the Keychain. The password is then needed to read the mail
    #[command(after_help = "With Touch ID on, the next command asks for a touch instead of the password.\n\nExamples:\n  malote vault lock\n\nJSON: {vault, removed}")]
    Lock,
    /// Ask for a touch before the saved mail can be read
    #[command(
        long_about = "Ask for a touch before the saved mail can be read.\n\n\
            The Mac's security chip then guards the key, and opens it only for your fingerprint or your\n\
            Mac's password. One touch lasts 15 minutes, for every program that runs malote; 'malote\n\
            vault lock' ends it sooner. Turning this off, or changing the password, always needs a new touch.\n\
            The vault password keeps working, also for your backups.\n\n\
            Daily sync with 'brew services' cannot touch the sensor, so it does not work together with this.",
        after_help = "Examples:\n  malote vault touch-id on\n  malote vault touch-id off\n\nJSON: {vault, vault_key_in}"
    )]
    TouchId {
        /// Turn it on or off
        #[arg(value_enum)]
        state: OnOff,
        /// To turn it off without a touch: read the vault password from standard input
        #[arg(long)]
        password_stdin: bool,
    },
    /// Move the saved mail to another folder or drive, and use it from now on
    #[command(
        long_about = "Move the saved mail to another folder or drive, and use it from now on.\n\n\
            The mail is copied and checked first. The old folder stays until you delete it yourself.\n\
            Every command then uses the new folder, also the daily sync. While the drive is not\n\
            connected they fail with exit code 4 and change nothing.",
        after_help = "Examples:\n  malote vault move /Volumes/USB/malote\n\nJSON: {vault, copied, old_folder}"
    )]
    Move {
        /// Destination: a new or empty folder, or an earlier copy. Its parent must exist
        folder: PathBuf,
    },
    /// Choose a new vault password
    #[command(
        long_about = "Choose a new vault password.\n\n\
            While the vault is unlocked the old password is not needed, so this also helps if you\n\
            forgot it. A backup keeps the old password until the next 'malote backup' to it.",
        after_help = "Examples:\n  malote vault password\n  malote vault password --password-stdin\n\nJSON: {vault, changed}"
    )]
    Password {
        /// Read the new password from standard input
        #[arg(long)]
        password_stdin: bool,
    },
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq)]
pub enum OnOff {
    On,
    Off,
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
