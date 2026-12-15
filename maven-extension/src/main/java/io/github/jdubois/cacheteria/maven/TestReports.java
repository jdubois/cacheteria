package io.github.jdubois.cacheteria.maven;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.nio.file.attribute.FileTime;
import java.util.HashMap;
import java.util.Map;

/** Evidence for a Testcontainers auto result, including non-clean Surefire runs. */
final class TestReports {
    private TestReports() {}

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

    static void validate(Path directory, Map<Path, FileTime> before, Rule rule) throws Exception {
        var reader = Extended.reportReader();
        boolean ran = false;
        for (var report : snapshot(directory).entrySet()) {
            if (report.getValue().equals(before.get(report.getKey()))) {
                throw new IllegalStateException("Testcontainers auto mode found stale test reports; run clean");
            }
            var suite = reader.parse(report.getKey().toFile()).getDocumentElement();
            if (!"0".equals(suite.getAttribute("skipped"))
                    || suite.getElementsByTagName("skipped").getLength() != 0) {
                throw new IllegalStateException("Testcontainers auto mode requires reports with zero skipped tests");
            }
            int tests = suite.getElementsByTagName("testcase").getLength();
            if (!"testsuite".equals(suite.getTagName())
                    || !Integer.toString(tests).equals(suite.getAttribute("tests"))
                    || !"0".equals(suite.getAttribute("errors"))
                    || !"0".equals(suite.getAttribute("failures"))
                    || (suite.hasAttribute("flakes") && !"0".equals(suite.getAttribute("flakes")))
                    || suite.getElementsByTagName("failure").getLength() != 0
                    || suite.getElementsByTagName("error").getLength() != 0
                    || suite.getElementsByTagName("flakyFailure").getLength() != 0
                    || suite.getElementsByTagName("flakyError").getLength() != 0) {
                throw new IllegalStateException("Testcontainers auto mode requires successful test reports");
            }
            ran |= tests > 0;
        }
        if (!ran) {
            throw new IllegalStateException("Testcontainers auto mode found no executed tests in XML reports");
        }
        var summary = directory.resolve("failsafe-summary.xml").toFile();
        if (rule == Rule.FAILSAFE && Extended.checkSummary(summary) != 0) {
            throw new IllegalStateException("Testcontainers auto mode requires zero skipped Failsafe tests");
        }
    }
}
