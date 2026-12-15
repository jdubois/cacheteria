package io.github.jdubois.cacheteria.maven;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.nio.file.attribute.FileTime;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.Map;
import org.w3c.dom.Element;

/** Evidence for a Testcontainers auto result, including non-clean Surefire runs. */
record TestReports(Map<String, String> expectedSkips) {
    static TestReports parse(String declarations) {
        Map<String, String> expected = new HashMap<>();
        for (String line : declarations.lines().toList()) {
            if (line.isBlank()) {
                continue;
            }
            String[] pair = line.strip().split("=", 2);
            if (pair.length != 2
                    || !pair[0].strip().matches("[\\p{javaJavaIdentifierPart}.]+#[^#=*]+")
                    || pair[1].isBlank()
                    || expected.putIfAbsent(pair[0].strip(), pair[1].strip()) != null) {
                throw new IllegalStateException(
                        "Invalid cacheteria.expectedSkips; use one unique class#test=reason per line");
            }
        }
        return new TestReports(Map.copyOf(expected));
    }

    static Map<Path, FileTime> snapshot(Path directory) throws IOException {
        Map<Path, FileTime> reports = new HashMap<>();
        if (!Files.notExists(directory)) {
            try (var files = Files.newDirectoryStream(directory, "TEST-*.xml")) {
                for (Path file : files) {
                    if (!Files.isRegularFile(file, LinkOption.NOFOLLOW_LINKS)) {
                        throw new IllegalStateException("Unexpected test report file type");
                    }
                    reports.put(file, Files.getLastModifiedTime(file));
                }
            }
        }
        return reports;
    }

    void validate(Path directory, Map<Path, FileTime> before, Rule rule) throws Exception {
        var reader = Extended.reportReader();
        var remaining = new HashMap<>(expectedSkips);
        var unexpected = new ArrayList<String>();
        int unexpectedCount = 0;
        int total = 0;
        int skipped = 0;
        for (var report : snapshot(directory).entrySet()) {
            if (report.getValue().equals(before.get(report.getKey()))) {
                throw new IllegalStateException("Testcontainers auto mode found stale test reports; run clean");
            }
            var suite = reader.parse(report.getKey().toFile()).getDocumentElement();
            var skips = suite.getElementsByTagName("skipped");
            int tests = suite.getElementsByTagName("testcase").getLength();
            if (!"testsuite".equals(suite.getTagName())
                    || !Integer.toString(tests).equals(suite.getAttribute("tests"))
                    || !Integer.toString(skips.getLength()).equals(suite.getAttribute("skipped"))
                    || !"0".equals(suite.getAttribute("errors"))
                    || !"0".equals(suite.getAttribute("failures"))
                    || (suite.hasAttribute("flakes") && !"0".equals(suite.getAttribute("flakes")))
                    || suite.getElementsByTagName("failure").getLength() != 0
                    || suite.getElementsByTagName("error").getLength() != 0
                    || suite.getElementsByTagName("flakyFailure").getLength() != 0
                    || suite.getElementsByTagName("flakyError").getLength() != 0) {
                throw new IllegalStateException("Testcontainers auto mode requires successful test reports");
            }
            for (int i = 0; i < skips.getLength(); i++) {
                var skip = (Element) skips.item(i);
                if (!(skip.getParentNode() instanceof Element test)
                        || !"testcase".equals(test.getTagName())
                        || test.getParentNode() != suite) {
                    throw new IllegalStateException("Testcontainers auto mode found an invalid skipped test");
                }
                String id = test.getAttribute("classname") + "#" + test.getAttribute("name");
                if (!reason(skip).equals(remaining.remove(id))) {
                    unexpectedCount++;
                    // Dynamic display names and skip messages can contain private test data.
                    if (unexpected.size() < 5
                            && id.length() <= 200
                            && id.matches("[\\p{javaJavaIdentifierPart}.]+#[\\p{javaJavaIdentifierPart}]+")) {
                        unexpected.add(id);
                    }
                }
            }
            total += tests;
            skipped += skips.getLength();
        }
        if (unexpectedCount > 0) {
            throw new IllegalStateException("Testcontainers auto mode - " + unexpectedCount
                    + (unexpectedCount == 1 ? " unexpected skip" : " unexpected skips")
                    + (unexpected.isEmpty() ? "" : " (" + String.join(", ", unexpected) + ")")
                    + "; check cacheteria.expectedSkips");
        }
        if (total <= skipped) {
            throw new IllegalStateException("Testcontainers auto mode found no executed tests in XML reports");
        }
        var summary = directory.resolve("failsafe-summary.xml").toFile();
        if (rule == Rule.FAILSAFE) {
            var counts = Extended.checkSummary(summary);
            if (counts.completed() != total || counts.skipped() != skipped) {
                throw new IllegalStateException("Testcontainers auto mode found inconsistent Failsafe test counts");
            }
        }
    }

    private static String reason(Element skip) {
        if (skip.hasAttribute("message")) {
            return skip.getAttribute("message");
        }
        // Surefire 3.6 can put a JUnit assumption in the exception text instead of @message.
        String type = "org.opentest4j.TestAbortedException";
        String body = skip.getTextContent();
        if (type.equals(skip.getAttribute("type"))
                && body.startsWith(type + ": ")
                && body.lines().skip(1).allMatch(line -> line.startsWith("\tat "))) {
            return body.substring(type.length() + 2).lines().findFirst().orElse("");
        }
        return "";
    }
}
