//! Colouring highlighted code: the roles a theme colours (`Palette::syntax`)
//! and which role each highlight capture (`keyword.control`, `string`, ...)
//! takes. Shared by editors, documentation and viewers so code looks the
//! same everywhere, in every language: a role is what the code is (a call,
//! a doc comment), not which language it's in.
use super::{Rgba, Syntax, Theme, color};
use egui::Color32;

/// What a piece of code is, as far as colouring goes. The first fourteen
/// are the colours every theme has; the rest are finer, each optional in a
/// theme and falling back to the role it refines (`fallback`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SyntaxRole {
    Text,
    Comment,
    Keyword,
    String,
    Number,
    Function,
    Type,
    Variable,
    Parameter,
    Property,
    Constant,
    Operator,
    Punctuation,
    Special,
    FunctionDeclaration,
    FunctionCall,
    MethodCall,
    Constructor,
    Macro,
    FunctionBuiltin,
    VariableBuiltin,
    /// `self`, `this`, `super`.
    SelfKeyword,
    /// `true`, `false` (`boolean` captures).
    Boolean,
    /// `null`, `nil`, `true` as `constant.builtin` captures.
    ConstantBuiltin,
    Attribute,
    Label,
    /// `escape` captures.
    Escape,
    /// `string.escape` captures.
    StringEscape,
    DocComment,
    Regexp,
    Tag,
    Namespace,
    Bracket,
    Field,
    EnumMember,
    TypeParameter,
}

/// The finer roles, in the order `SyntaxPalette` keeps their colours.
const FINE: [SyntaxRole; 22] = [
    SyntaxRole::FunctionDeclaration,
    SyntaxRole::FunctionCall,
    SyntaxRole::MethodCall,
    SyntaxRole::Constructor,
    SyntaxRole::Macro,
    SyntaxRole::FunctionBuiltin,
    SyntaxRole::VariableBuiltin,
    SyntaxRole::SelfKeyword,
    SyntaxRole::Boolean,
    SyntaxRole::ConstantBuiltin,
    SyntaxRole::Attribute,
    SyntaxRole::Label,
    SyntaxRole::Escape,
    SyntaxRole::StringEscape,
    SyntaxRole::DocComment,
    SyntaxRole::Regexp,
    SyntaxRole::Tag,
    SyntaxRole::Namespace,
    SyntaxRole::Bracket,
    SyntaxRole::Field,
    SyntaxRole::EnumMember,
    SyntaxRole::TypeParameter,
];

/// The base roles, in their `Syntax::colors` order.
const BASE: [SyntaxRole; 14] = [
    SyntaxRole::Text,
    SyntaxRole::Comment,
    SyntaxRole::Keyword,
    SyntaxRole::String,
    SyntaxRole::Number,
    SyntaxRole::Function,
    SyntaxRole::Type,
    SyntaxRole::Variable,
    SyntaxRole::Parameter,
    SyntaxRole::Property,
    SyntaxRole::Constant,
    SyntaxRole::Operator,
    SyntaxRole::Punctuation,
    SyntaxRole::Special,
];

impl SyntaxRole {
    /// The role of a highlight capture: by its first part (`keyword` in
    /// `keyword.control.rust`), refined by the rest (`function.call`,
    /// `comment.documentation`); `None` for captures no role covers.
    pub fn of_capture(capture: &str) -> Option<Self> {
        let mut parts = capture.split('.');
        let first = parts.next().unwrap_or(capture);
        let rest: Vec<&str> = parts.collect();
        let has = |part: &str| rest.contains(&part);
        Some(match first {
            "comment" if has("documentation") || has("doc") => Self::DocComment,
            "comment" => Self::Comment,
            "string" | "character" | "text" if has("escape") => Self::StringEscape,
            "string" if has("regex") || has("regexp") => Self::Regexp,
            // `text.*`: Markdown titles, code and links.
            "string" | "character" | "text" => Self::String,
            "escape" => Self::Escape,
            "keyword" | "conditional" | "repeat" | "exception" | "include" | "preproc"
            | "storageclass" => Self::Keyword,
            "operator" => Self::Operator,
            "number" | "float" => Self::Number,
            "boolean" => Self::Boolean,
            "constant" if has("builtin") || has("null") => Self::ConstantBuiltin,
            "constant" if has("enum_member") => Self::EnumMember,
            "constant" => Self::Constant,
            "function" | "method" if has("builtin") => Self::FunctionBuiltin,
            "function" | "method" if has("macro") => Self::Macro,
            "function" | "method" if has("declaration") || has("definition") => {
                Self::FunctionDeclaration
            }
            "function" | "method" if has("call") && (first == "method" || has("method")) => {
                Self::MethodCall
            }
            "function" | "method" if has("call") => Self::FunctionCall,
            "function" | "method" => Self::Function,
            "constructor" if has("enum_member") => Self::EnumMember,
            "constructor" => Self::Constructor,
            "type" if has("parameter") => Self::TypeParameter,
            "type" => Self::Type,
            "namespace" | "module" => Self::Namespace,
            "tag" => Self::Tag,
            "attribute" => Self::Attribute,
            "variable" if has("self") => Self::SelfKeyword,
            "variable" if has("builtin") => Self::VariableBuiltin,
            "variable" if has("parameter") => Self::Parameter,
            "variable" if has("member") => Self::Field,
            "variable" => Self::Variable,
            "field" => Self::Field,
            "parameter" => Self::Parameter,
            "property" => Self::Property,
            "punctuation" if has("bracket") => Self::Bracket,
            "punctuation" | "delimiter" => Self::Punctuation,
            "label" => Self::Label,
            "special" | "embedded" | "macro" => Self::Special,
            _ => return None,
        })
    }

    /// The role whose colour this one takes when the theme has none for it.
    pub fn fallback(self) -> Option<Self> {
        Some(match self {
            Self::FunctionDeclaration | Self::FunctionCall | Self::Constructor => Self::Function,
            Self::MethodCall | Self::Macro | Self::FunctionBuiltin => Self::FunctionCall,
            Self::VariableBuiltin | Self::Field => Self::Variable,
            Self::SelfKeyword => Self::VariableBuiltin,
            Self::Boolean => Self::Number,
            Self::ConstantBuiltin | Self::EnumMember => Self::Constant,
            Self::Attribute | Self::Tag | Self::Namespace | Self::TypeParameter => Self::Type,
            Self::Label | Self::Escape => Self::Special,
            Self::StringEscape | Self::Regexp => Self::String,
            Self::DocComment => Self::Comment,
            Self::Bracket => Self::Punctuation,
            _ => return None,
        })
    }

    /// Its colour's name in a theme's `syntax` table. Some roles share one:
    /// `builtin`, `boolean` and `escape` each colour two.
    pub fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Comment => "comment",
            Self::Keyword => "keyword",
            Self::String => "string",
            Self::Number => "number",
            Self::Function => "function",
            Self::Type => "type",
            Self::Variable => "variable",
            Self::Parameter => "parameter",
            Self::Property => "property",
            Self::Constant => "constant",
            Self::Operator => "operator",
            Self::Punctuation => "punctuation",
            Self::Special => "special",
            Self::FunctionDeclaration => "function_declaration",
            Self::FunctionCall => "function_call",
            Self::MethodCall => "method_call",
            Self::Constructor => "constructor",
            Self::Macro => "macro",
            Self::FunctionBuiltin | Self::VariableBuiltin => "builtin",
            Self::SelfKeyword => "self_keyword",
            Self::Boolean | Self::ConstantBuiltin => "boolean",
            Self::Attribute => "attribute",
            Self::Label => "label",
            Self::Escape | Self::StringEscape => "escape",
            Self::DocComment => "doc_comment",
            Self::Regexp => "regexp",
            Self::Tag => "tag",
            Self::Namespace => "namespace",
            Self::Bracket => "brace",
            Self::Field => "field",
            Self::EnumMember => "enum_member",
            Self::TypeParameter => "type_parameter",
        }
    }

    /// A role by its colour's name (the first, for shared names).
    pub fn named(name: &str) -> Option<Self> {
        BASE.into_iter().chain(FINE).find(|role| role.name() == name)
    }
}

/// The colour a theme sets for a finer role, if it does.
fn fine_color(syntax: &Syntax, role: SyntaxRole) -> Option<Rgba> {
    match role {
        SyntaxRole::FunctionDeclaration => syntax.function_declaration,
        SyntaxRole::FunctionCall => syntax.function_call,
        SyntaxRole::MethodCall => syntax.method_call,
        SyntaxRole::Constructor => syntax.constructor,
        SyntaxRole::Macro => syntax.r#macro,
        SyntaxRole::FunctionBuiltin | SyntaxRole::VariableBuiltin => syntax.builtin,
        SyntaxRole::SelfKeyword => syntax.self_keyword,
        SyntaxRole::Boolean | SyntaxRole::ConstantBuiltin => syntax.boolean,
        SyntaxRole::Attribute => syntax.attribute,
        SyntaxRole::Label => syntax.label,
        SyntaxRole::Escape | SyntaxRole::StringEscape => syntax.escape,
        SyntaxRole::DocComment => syntax.doc_comment,
        SyntaxRole::Regexp => syntax.regexp,
        SyntaxRole::Tag => syntax.tag,
        SyntaxRole::Namespace => syntax.namespace,
        SyntaxRole::Bracket => syntax.brace,
        SyntaxRole::Field => syntax.field,
        SyntaxRole::EnumMember => syntax.enum_member,
        SyntaxRole::TypeParameter => syntax.type_parameter,
        _ => None,
    }
}

/// A theme's code colours, ready to paint. Colours (and italics) affect
/// glyphs only; layout stays the same.
#[derive(Clone, Debug, PartialEq)]
pub struct SyntaxPalette {
    pub text: Color32,
    pub comment: Color32,
    pub keyword: Color32,
    pub string: Color32,
    pub number: Color32,
    pub function: Color32,
    pub r#type: Color32,
    pub variable: Color32,
    pub parameter: Color32,
    pub property: Color32,
    pub constant: Color32,
    pub operator: Color32,
    pub punctuation: Color32,
    pub special: Color32,
    /// The finer roles' colours (`FINE`'s order), each resolved through its
    /// fallbacks, and whether each role (base then fine) is in italics.
    fine: [Color32; FINE.len()],
    italic: [bool; BASE.len() + FINE.len()],
    /// Behind the caret's line.
    pub current_line: Color32,
    /// The bracket pair at the caret.
    pub matched_brace: Color32,
    /// Indent guides, and the one of the caret's block.
    pub indent_guide: Color32,
    pub indent_guide_selected: Color32,
    /// Unused code's glyphs.
    pub unused: Color32,
    /// The editor's colours the theme sets; `None` where the editor uses
    /// its own (from the UI theme).
    pub caret: Option<Color32>,
    pub selection: Option<Color32>,
    pub line_number: Option<Color32>,
    pub line_number_current: Option<Color32>,
    pub occurrence: Option<Color32>,
    pub search_match: Option<Color32>,
    pub folded: Option<Color32>,
    pub folded_background: Option<Color32>,
    pub error: Option<Color32>,
    pub warning: Option<Color32>,
    pub weak_warning: Option<Color32>,
    pub info: Option<Color32>,
    pub deprecated: Option<Color32>,
    pub diff_inserted: Option<Color32>,
    pub diff_deleted: Option<Color32>,
    /// The gutter's marks of lines added, changed and deleted since the last commit.
    pub added_lines: Color32,
    pub modified_lines: Color32,
    pub deleted_lines: Color32,
    /// The theme's colours for particular captures, longest name first.
    captures: Vec<(String, Color32)>,
}

impl Default for SyntaxPalette {
    fn default() -> Self {
        Self::from_theme(&Theme::default())
    }
}

impl SyntaxPalette {
    pub fn from_theme(theme: &Theme) -> Self {
        let syntax = &theme.palette.syntax;
        let tint = |alpha: f32| {
            let mut tint = syntax.text;
            tint[3] = alpha;
            color(tint)
        };
        let base = syntax.colors().map(color);
        // A finer role's colour: its own, else its fallback's (in turn).
        let resolve = |role: SyntaxRole| -> (SyntaxRole, Color32) {
            let mut role = role;
            loop {
                if let Some(index) = BASE.iter().position(|&r| r == role) {
                    return (role, base[index]);
                }
                if let Some(own) = fine_color(syntax, role) {
                    return (role, color(own));
                }
                role = role.fallback().expect("finer roles fall back");
            }
        };
        let fine = FINE.map(|role| resolve(role).1);
        // In italics if the role whose colour it takes is.
        let italic_named = |role: SyntaxRole| syntax.italic.iter().any(|name| name == role.name());
        let mut italic = [false; BASE.len() + FINE.len()];
        for (index, role) in BASE.into_iter().chain(FINE).enumerate() {
            italic[index] = italic_named(resolve(role).0);
        }
        let option = |value: Option<Rgba>| value.map(color);
        Self {
            text: base[0],
            comment: base[1],
            keyword: base[2],
            string: base[3],
            number: base[4],
            function: base[5],
            r#type: base[6],
            variable: base[7],
            parameter: base[8],
            property: base[9],
            constant: base[10],
            operator: base[11],
            punctuation: base[12],
            special: base[13],
            fine,
            italic,
            current_line: syntax.current_line.map_or_else(|| tint(0.06), color),
            matched_brace: syntax.matched_brace.map_or(color(syntax.special), color),
            indent_guide: syntax.indent_guide.map_or_else(|| tint(0.10), color),
            indent_guide_selected: syntax.indent_guide_selected.map_or_else(|| tint(0.32), color),
            unused: syntax.unused.map_or(color(syntax.comment), color),
            caret: option(syntax.caret),
            selection: option(syntax.selection),
            line_number: option(syntax.line_number),
            line_number_current: option(syntax.line_number_current),
            occurrence: option(syntax.occurrence),
            search_match: option(syntax.search_match),
            folded: option(syntax.folded),
            folded_background: option(syntax.folded_background),
            error: option(syntax.error),
            warning: option(syntax.warning),
            weak_warning: option(syntax.weak_warning),
            info: option(syntax.info),
            deprecated: option(syntax.deprecated),
            diff_inserted: option(syntax.diff_inserted),
            diff_deleted: option(syntax.diff_deleted),
            added_lines: color(syntax.added_lines.unwrap_or(theme.palette.success)),
            modified_lines: color(syntax.modified_lines.unwrap_or(theme.palette.terminal[4])),
            deleted_lines: color(syntax.deleted_lines.unwrap_or(theme.palette.error)),
            captures: {
                let mut captures: Vec<(String, Color32)> = syntax
                    .captures
                    .iter()
                    .map(|(name, rgba)| (name.clone(), color(*rgba)))
                    .collect();
                captures.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
                captures
            },
        }
    }

    pub fn role(&self, role: SyntaxRole) -> Color32 {
        match role {
            SyntaxRole::Text => self.text,
            SyntaxRole::Comment => self.comment,
            SyntaxRole::Keyword => self.keyword,
            SyntaxRole::String => self.string,
            SyntaxRole::Number => self.number,
            SyntaxRole::Function => self.function,
            SyntaxRole::Type => self.r#type,
            SyntaxRole::Variable => self.variable,
            SyntaxRole::Parameter => self.parameter,
            SyntaxRole::Property => self.property,
            SyntaxRole::Constant => self.constant,
            SyntaxRole::Operator => self.operator,
            SyntaxRole::Punctuation => self.punctuation,
            SyntaxRole::Special => self.special,
            fine => self.fine[FINE.iter().position(|&r| r == fine).unwrap_or(0)],
        }
    }

    /// Whether `role` is drawn in italics.
    pub fn italic(&self, role: SyntaxRole) -> bool {
        BASE.iter()
            .chain(&FINE)
            .position(|&r| r == role)
            .is_some_and(|index| self.italic[index])
    }

    /// The colour of highlight `capture`, or `normal` if no role covers it.
    pub fn color(&self, capture: &str, normal: Color32) -> Color32 {
        SyntaxRole::of_capture(capture).map_or(normal, |role| self.role(role))
    }

    /// The colour of highlight `capture` and whether it's in italics.
    pub fn format(&self, capture: &str, normal: Color32) -> (Color32, bool) {
        let role = SyntaxRole::of_capture(capture);
        let italic = role.is_some_and(|role| self.italic(role));
        // The theme's colour for this capture, if it has one.
        if let Some((_, own)) = self.captures.iter().find(|(name, _)| {
            capture == name
                || capture
                    .strip_prefix(name.as_str())
                    .is_some_and(|rest| rest.starts_with('.'))
        }) {
            return (*own, italic);
        }
        role.map_or((normal, false), |role| (self.role(role), italic))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_theme_colours_its_own_captures_and_the_rest_by_role() {
        let mut theme = Theme::default();
        let pink = [1.0, 0.0, 0.5, 1.0];
        theme.palette.syntax.captures.insert("property.instance".into(), pink);
        let palette = SyntaxPalette::from_theme(&theme);
        let normal = Color32::WHITE;
        assert_eq!(palette.format("property.instance", normal).0, color(pink));
        assert_eq!(palette.format("property.instance.more", normal).0, color(pink));
        assert_eq!(palette.format("property", normal).0, palette.property);
        assert_eq!(palette.format("property.instances", normal).0, palette.property);
    }

    #[test]
    fn captures_take_the_role_of_their_first_part() {
        assert_eq!(
            SyntaxRole::of_capture("keyword.control.rust"),
            Some(SyntaxRole::Keyword)
        );
        assert_eq!(SyntaxRole::of_capture("method"), Some(SyntaxRole::Function));
        assert_eq!(
            SyntaxRole::of_capture("text.title"),
            Some(SyntaxRole::String)
        );
        assert_eq!(SyntaxRole::of_capture("none"), None);
    }

    #[test]
    fn captures_are_refined_by_the_rest() {
        let role = SyntaxRole::of_capture;
        assert_eq!(role("function.call"), Some(SyntaxRole::FunctionCall));
        assert_eq!(role("function.method.call"), Some(SyntaxRole::MethodCall));
        assert_eq!(role("method.call"), Some(SyntaxRole::MethodCall));
        assert_eq!(
            role("function.declaration"),
            Some(SyntaxRole::FunctionDeclaration)
        );
        assert_eq!(role("function.builtin"), Some(SyntaxRole::FunctionBuiltin));
        assert_eq!(role("function.macro"), Some(SyntaxRole::Macro));
        assert_eq!(role("comment.documentation"), Some(SyntaxRole::DocComment));
        assert_eq!(role("string.escape"), Some(SyntaxRole::StringEscape));
        assert_eq!(role("escape"), Some(SyntaxRole::Escape));
        assert_eq!(role("string.regex"), Some(SyntaxRole::Regexp));
        assert_eq!(role("string.special.regex"), Some(SyntaxRole::Regexp));
        assert_eq!(role("punctuation.bracket"), Some(SyntaxRole::Bracket));
        assert_eq!(role("variable.builtin.self"), Some(SyntaxRole::SelfKeyword));
        assert_eq!(role("variable.member"), Some(SyntaxRole::Field));
        assert_eq!(role("constant.builtin"), Some(SyntaxRole::ConstantBuiltin));
        assert_eq!(role("constant.enum_member"), Some(SyntaxRole::EnumMember));
        assert_eq!(role("type.parameter"), Some(SyntaxRole::TypeParameter));
        assert_eq!(role("module"), Some(SyntaxRole::Namespace));
    }

    #[test]
    fn finer_roles_fall_back_to_what_they_refine() {
        // The default theme has none of them: today's colours.
        let palette = SyntaxPalette::default();
        assert_eq!(palette.role(SyntaxRole::MethodCall), palette.function);
        assert_eq!(palette.role(SyntaxRole::DocComment), palette.comment);
        assert_eq!(palette.role(SyntaxRole::Bracket), palette.punctuation);
        assert_eq!(palette.role(SyntaxRole::SelfKeyword), palette.variable);
        assert!(!palette.italic(SyntaxRole::DocComment));
    }

    #[test]
    fn finer_colours_and_italics_apply() {
        let mut theme = Theme::default();
        let syntax = &mut theme.palette.syntax;
        syntax.function_call = Some([1.0, 0.0, 0.0, 1.0]);
        syntax.italic = vec!["comment".into(), "function_call".into()];
        let palette = SyntaxPalette::from_theme(&theme);
        // A method call takes the function call's colour, and its italics.
        assert_eq!(palette.role(SyntaxRole::MethodCall), Color32::RED);
        assert!(palette.italic(SyntaxRole::MethodCall));
        // A doc comment without a colour of its own is a comment.
        assert!(palette.italic(SyntaxRole::DocComment));
        assert!(!palette.italic(SyntaxRole::FunctionDeclaration));
        assert_eq!(SyntaxRole::named("brace"), Some(SyntaxRole::Bracket));
    }

    #[test]
    fn omorfia_sets_every_finer_role_it_has() {
        for file in [
            include_str!("../../../../../bed/themes/omorfia-editor.ron"),
            include_str!("../../../../../bed/themes/omorfia-dark.ron"),
        ] {
            let theme = Theme::from_ron(file).expect("Omorfia parses");
            let palette = SyntaxPalette::from_theme(&theme);
            assert_eq!(palette.role(SyntaxRole::FunctionCall), Color32::from_rgb(0x64, 0xb5, 0xf6));
            assert_eq!(palette.role(SyntaxRole::MethodCall), Color32::from_rgb(0x90, 0xca, 0xf9));
            assert!(palette.italic(SyntaxRole::DocComment));
            assert!(!palette.italic(SyntaxRole::Comment));
            assert_eq!(palette.selection, Some(Color32::from_rgb(0x3c, 0x27, 0x5c)));
            // Round trip: what the theme editor saves reads back the same.
            assert_eq!(Theme::from_ron(&theme.to_ron()), Ok(theme));
        }
    }

    #[test]
    fn unknown_captures_keep_the_normal_colour() {
        let palette = SyntaxPalette::default();
        assert_eq!(palette.color("comment", Color32::RED), palette.comment);
        assert_eq!(palette.color("nothing", Color32::RED), Color32::RED);
    }
}
