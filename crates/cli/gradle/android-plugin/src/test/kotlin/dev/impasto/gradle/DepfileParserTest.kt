package dev.impasto.gradle

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.io.TempDir
import java.io.File
import java.nio.file.Path

class DepfileParserTest {
    @Test
    fun parsesSimpleAndEscapedEntries() {
        val content = "out/framework-outputs.json: /app/src/main.tsx /app/with\\ space/a\\#b.tsx /app/c.toml\n"
        val parsed = DepfileParser.parseContent(content).map(File::getPath)
        assertEquals(
            listOf("/app/src/main.tsx", "/app/with space/a#b.tsx", "/app/c.toml"),
            parsed,
        )
    }

    @Test
    fun parsesLineContinuationsAndWindowsPaths() {
        val content = "C:\\out\\contract.json: C:\\app\\src\\main.tsx \\\n  C:\\app\\app.toml\n"
        val parsed = DepfileParser.parseContent(content).map(File::getPath)
        assertEquals(
            listOf("C:\\app\\src\\main.tsx", "C:\\app\\app.toml"),
            parsed,
        )
    }

    @Test
    fun missingOrEmptyFileReturnsEmptyList(@TempDir tempDir: Path) {
        assertTrue(DepfileParser.parseInputs(tempDir.resolve("missing.d").toFile()).isEmpty())
        assertTrue(DepfileParser.parseContent("").isEmpty())
    }
}
