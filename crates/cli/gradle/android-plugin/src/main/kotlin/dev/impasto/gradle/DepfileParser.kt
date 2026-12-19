package dev.impasto.gradle

import java.io.File

/**
 * Parses Make-style depfiles produced by `impasto assemble --depfile <path>`.
 */
object DepfileParser {
    fun parseInputs(depfile: File): List<File> {
        if (!depfile.isFile) {
            return emptyList()
        }
        return parseContent(depfile.readText(Charsets.UTF_8))
    }

    fun parseContent(content: String): List<File> {
        if (content.isBlank()) {
            return emptyList()
        }
        // Unwrap backslash line continuations.
        val normalized = content
            .replace("\r\n", "\n")
            .replace("\\\n", " ")
        val colonIndex = findTargetSeparator(normalized) ?: return emptyList()
        val depsPart = normalized.substring(colonIndex + 1)
        val results = mutableListOf<File>()
        val current = StringBuilder()
        var index = 0
        while (index < depsPart.length) {
            val ch = depsPart[index]
            when {
                ch == '\\' && index + 1 < depsPart.length -> {
                    val next = depsPart[index + 1]
                    if (next == ' ' || next == '#' || next == '\\' || next == ':') {
                        current.append(next)
                        index += 2
                    } else {
                        current.append(ch)
                        index += 1
                    }
                }
                ch.isWhitespace() -> {
                    if (current.isNotEmpty()) {
                        results.add(File(current.toString()))
                        current.clear()
                    }
                    index += 1
                }
                else -> {
                    current.append(ch)
                    index += 1
                }
            }
        }
        if (current.isNotEmpty()) {
            results.add(File(current.toString()))
        }
        return results
    }

    private fun findTargetSeparator(line: String): Int? {
        var i = 0
        while (i < line.length) {
            val ch = line[i]
            if (ch == '\\' && i + 1 < line.length) {
                i += 2
                continue
            }
            if (ch == ':') {
                // Skip Windows drive letters like C:\foo\bar.
                val next = line.getOrNull(i + 1)
                if (i == 1 && line[0].isLetter() && (next == '\\' || next == '/')) {
                    i += 1
                    continue
                }
                return i
            }
            i += 1
        }
        return null
    }
}
