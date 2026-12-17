import SwiftUI
import UIKit

/// A reply's Markdown, in blocks: paragraphs, headings, lists, quotes, tables
/// and code you can copy. Read again as it streams in, so an open code block
/// shows as code.
struct MarkdownView: View {
    let text: String

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            ForEach(Array(Markdown.blocks(in: text).enumerated()), id: \.offset) { _, block in
                view(for: block)
            }
        }
    }

    @ViewBuilder
    private func view(for block: Markdown.Block) -> some View {
        switch block {
        case .paragraph(let text):
            Text(Markdown.inline(text))
        case .heading(let level, let text):
            Text(Markdown.inline(text))
                .font(.inter(level == 1 ? 21 : level == 2 ? 18 : 16, semibold: true))
        case .item(let marker, let text, let depth):
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Text(marker).monospacedDigit()
                Text(Markdown.inline(text))
            }
            .padding(.leading, CGFloat(depth) * 16)
        case .quote(let text):
            Text(Markdown.inline(text))
                .foregroundStyle(Anvil.text2)
                .padding(.leading, 10)
                .overlay(alignment: .leading) {
                    Rectangle().fill(Anvil.borderStrong).frame(width: 3)
                }
        case .code(let language, let code):
            CodeBlock(language: language, code: code)
        case .table(let rows):
            ScrollView(.horizontal) {
                Text(rows).font(.mono(12)).padding(8)
            }
            .background(Anvil.code, in: RoundedRectangle(cornerRadius: Anvil.radius))
            .overlay(RoundedRectangle(cornerRadius: Anvil.radius).stroke(Anvil.border))
        case .rule:
            Rectangle().fill(Anvil.border).frame(height: 1)
        }
    }
}

struct CodeBlock: View {
    let language: String?
    let code: String
    @State private var copied = false

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text(language ?? "code").font(.inter(12)).foregroundStyle(Anvil.text3)
                Spacer()
                Button(copied ? "Copied" : "Copy", systemImage: copied ? "checkmark" : "doc.on.doc") {
                    UIPasteboard.general.string = code
                    copied = true
                }
                .font(.inter(12))
                .foregroundStyle(Anvil.text2)
                .buttonStyle(.borderless)
            }
            .padding(.horizontal, 10)
            .padding(.top, 6)
            ScrollView(.horizontal) {
                Text(code)
                    .font(.mono(13))
                    .foregroundStyle(Anvil.text)
                    .textSelection(.enabled)
                    .padding(10)
            }
        }
        .background(Anvil.code, in: RoundedRectangle(cornerRadius: Anvil.radius))
        .overlay(RoundedRectangle(cornerRadius: Anvil.radius).stroke(Anvil.border))
    }
}

/// Just enough Markdown for what models write.
enum Markdown {
    enum Block: Equatable {
        case paragraph(String)
        case heading(Int, String)
        /// "•" or "3.", the text, and how deep in the list.
        case item(String, String, Int)
        case quote(String)
        case code(String?, String)
        case table(String)
        case rule
    }

    static func blocks(in text: String) -> [Block] {
        var blocks: [Block] = []
        var paragraph: [String] = []
        var table: [String] = []
        var code: [String]?
        var language: String?
        func flush() {
            if !paragraph.isEmpty {
                blocks.append(.paragraph(paragraph.joined(separator: "\n")))
                paragraph = []
            }
            if !table.isEmpty {
                blocks.append(.table(table.joined(separator: "\n")))
                table = []
            }
        }
        for raw in text.components(separatedBy: "\n") {
            let line = raw.trimmingCharacters(in: .whitespaces)
            if var lines = code {
                if line.hasPrefix("```") {
                    blocks.append(.code(language, lines.joined(separator: "\n")))
                    code = nil
                } else {
                    lines.append(raw)
                    code = lines
                }
                continue
            }
            if line.hasPrefix("```") {
                flush()
                let named = line.dropFirst(3).trimmingCharacters(in: .whitespaces)
                language = named.isEmpty ? nil : named
                code = []
            } else if line.isEmpty {
                flush()
            } else if line.hasPrefix("|") {
                if !paragraph.isEmpty {
                    flush()
                }
                table.append(line)
            } else if let heading = heading(line) {
                flush()
                blocks.append(heading)
            } else if ["---", "***", "___"].contains(line) {
                flush()
                blocks.append(.rule)
            } else if let item = item(raw) {
                flush()
                blocks.append(item)
            } else if line.hasPrefix(">") {
                flush()
                blocks.append(.quote(line.dropFirst().trimmingCharacters(in: .whitespaces)))
            } else {
                if !table.isEmpty {
                    flush()
                }
                paragraph.append(line)
            }
        }
        flush()
        // Still being written.
        if let code {
            blocks.append(.code(language, code.joined(separator: "\n")))
        }
        return blocks
    }

    private static func heading(_ line: String) -> Block? {
        let hashes = line.prefix { $0 == "#" }.count
        guard (1...6).contains(hashes), line.dropFirst(hashes).first == " " else {
            return nil
        }
        return .heading(hashes, line.dropFirst(hashes + 1).trimmingCharacters(in: .whitespaces))
    }

    private static func item(_ raw: String) -> Block? {
        let indent = raw.prefix { $0 == " " }.count
        let line = raw.dropFirst(indent)
        for bullet in ["- ", "* ", "+ "] where line.hasPrefix(bullet) {
            return .item("•", String(line.dropFirst(2)), indent / 2)
        }
        let digits = line.prefix { $0.isNumber }
        let rest = line.dropFirst(digits.count)
        if !digits.isEmpty, digits.count <= 3, rest.hasPrefix(". ") || rest.hasPrefix(") ") {
            return .item("\(digits).", String(rest.dropFirst(2)), indent / 2)
        }
        return nil
    }

    /// Bold, italics, `code` and links inside a line.
    static func inline(_ text: String) -> AttributedString {
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        return (try? AttributedString(markdown: text, options: options)) ?? AttributedString(text)
    }
}
