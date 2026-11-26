use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use proc_macro2::Span;
use syn::parse::{Parse, ParseStream};
use syn::spanned::Spanned;
use syn::{Expr, ExprLit, Lit, LitStr, Token};

pub struct SynFilePath {
    path_literal: String,
    /// The directory the `extern fn` paths of the file are relative to: the project root they
    /// were keyed by. Defaults to the directory of the file.
    raw_root_literal: Option<String>,
}

pub struct SimfContent {
    pub content: String,
    pub contract_name: String,
    pub path: PathBuf,
    /// The directory the `extern fn` paths of `content` are relative to.
    pub raw_root: PathBuf,
}

impl Parse for SynFilePath {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let expr = input.parse::<Expr>()?;
        let path_literal = match expr {
            Expr::Lit(ExprLit { lit: Lit::Str(s), .. }) => Ok(s.value()),
            _ => Err(syn::Error::new(expr.span(), "Expected string literal")),
        }?;

        let mut raw_root_literal = None;
        if input.parse::<Option<Token![,]>>()?.is_some() && !input.is_empty() {
            let key = input.parse::<syn::Ident>()?;
            if key != "raw_root" {
                return Err(syn::Error::new(key.span(), "Expected `raw_root = \"<dir>\"`"));
            }
            input.parse::<Token![=]>()?;
            raw_root_literal = Some(input.parse::<LitStr>()?.value());
            input.parse::<Option<Token![,]>>()?;
        }

        Ok(Self {
            path_literal,
            raw_root_literal,
        })
    }
}

impl SynFilePath {
    /// A path literal of the macro: relative to `CARGO_MANIFEST_DIR` unless absolute.
    fn resolve(literal: &str) -> syn::Result<PathBuf> {
        let path = PathBuf::from_str(literal).unwrap();

        if path.is_absolute() {
            return Ok(path);
        }

        let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").map_err(|_| {
            syn::Error::new(
                proc_macro2::Span::call_site(),
                "CARGO_MANIFEST_DIR not set - macro must be used within a Cargo workspace",
            )
        })?;

        Ok(PathBuf::from(manifest_dir).join(literal))
    }

    #[inline]
    fn validate_path(&self) -> syn::Result<PathBuf> {
        let path = Self::resolve(&self.path_literal)?;

        if !path.is_file() {
            return Err(syn::Error::new(
                proc_macro2::Span::call_site(),
                format!(
                    "File not found, look path: '{}', is file: '{}', canonical: '{:?}'",
                    path.display(),
                    path.is_file(),
                    path.canonicalize()
                ),
            ));
        }
        Ok(path)
    }
}

impl SimfContent {
    /// Evaluates the path expression and extracts Simf content.
    ///
    /// # Errors
    /// Returns a `syn::Error` if the path is invalid or the file cannot be read.
    pub fn new(syn_file_path: &SynFilePath) -> syn::Result<Self> {
        let path = syn_file_path.validate_path()?;

        let mut content = Self::extract_content_from_path(&path).map_err(|e| syn::Error::new(Span::call_site(), e))?;
        if let Some(raw_root) = &syn_file_path.raw_root_literal {
            content.raw_root = SynFilePath::resolve(raw_root)?;
        }

        Ok(content)
    }

    /// Extracts the contract content from the path and prepares the contract name.
    ///
    /// # Errors
    /// Returns a `std::io::Error` if the file cannot be opened or the contract name cannot be prepared.
    pub fn extract_content_from_path(path: &PathBuf) -> std::io::Result<SimfContent> {
        let contract_name = {
            let name = path
                .file_prefix()
                .ok_or(std::io::Error::other(format!(
                    "No file prefix in file: '{}'",
                    path.display()
                )))?
                .to_string_lossy();

            Self::prepare_contract_name(name.as_ref())?
        };

        let mut content = String::new();
        let mut x = File::open(path)?;

        x.read_to_string(&mut content)?;

        Ok(SimfContent {
            content,
            contract_name,
            path: path.clone(),
            raw_root: path.parent().map(Path::to_path_buf).unwrap_or_default(),
        })
    }

    /// Prepares a contract name for use as a Rust module/identifier.
    ///
    /// Converts the input to a valid lowercase Rust identifier by:
    /// - Trimming whitespace
    /// - Converting to lowercase
    /// - Replacing invalid characters with underscores
    /// - Ensuring it starts with a letter or underscore (not a digit)
    /// - Validating it's not a reserved keyword
    ///
    /// # Errors
    /// Returns an `std::io::Error` if:
    /// - The contract name is empty after trimming.
    /// - The contract name is a reserved Rust keyword.
    /// - The contract name is not a valid Rust identifier.
    ///
    /// # Examples
    /// - `"MyContract"` → `"mycontract"`
    /// - `"My-Contract-V2"` → `"my_contract_v2"`
    /// - `"123Invalid"` → Error (starts with digit)
    /// - `"valid_name"` → `"valid_name"`
    pub fn prepare_contract_name(name: &str) -> std::io::Result<String> {
        let trimmed = name.trim_matches(|c: char| c.is_whitespace());

        if trimmed.is_empty() {
            return Err(std::io::Error::other("Contract name cannot be empty"));
        }

        let mut result = trimmed.to_lowercase();

        result = result
            .chars()
            .map(|c| if c.is_alphanumeric() || c == '_' { c } else { '_' })
            .collect();

        while result.contains("__") {
            result = result.replace("__", "_");
        }

        result = result.trim_matches('_').to_string();

        if result.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            result = format!("_{result}");
        }

        if Self::is_reserved_keyword(&result) {
            return Err(std::io::Error::other(format!(
                "Contract name '{result}' is a reserved Rust keyword"
            )));
        }

        if !Self::is_valid_rust_identifier(&result) {
            return Err(std::io::Error::other(format!(
                "Contract name '{result}' is not a valid Rust identifier"
            )));
        }

        Ok(result)
    }

    /// Checks if a string is a valid Rust identifier
    #[inline]
    fn is_valid_rust_identifier(s: &str) -> bool {
        if s.is_empty() {
            return false;
        }

        let first = s.chars().next().unwrap();

        // First char must be letter or underscore
        if !first.is_alphabetic() && first != '_' {
            return false;
        }

        s.chars().all(|c| c.is_alphanumeric() || c == '_')
    }

    /// Checks if a string is a Rust reserved keyword (only checks keywords, not format)
    ///
    /// This function validates against Rust's actual reserved keywords.
    /// Valid identifiers like "hello" will return false (not a keyword).
    #[inline]
    fn is_reserved_keyword(s: &str) -> bool {
        syn::parse_str::<syn::Ident>(s).is_err()
    }
}
