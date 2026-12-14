package io.github.jdubois.cacheteria.maven;

import java.io.IOException;
import java.util.LinkedHashSet;
import java.util.Set;
import java.util.concurrent.TimeUnit;
import org.apache.maven.execution.MavenSession;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

final class ImagePrefetch implements AutoCloseable {
    private static final Logger LOG = LoggerFactory.getLogger("cacheteria");
    private final Thread worker;

    static ImagePrefetch start(MavenSession session) {
        String value = CacheteriaClient.prop(session, "cacheteria.prefetchImages", null);
        if (value == null
                || session.isOffline()
                || !Boolean.parseBoolean(CacheteriaClient.prop(session, "cacheteria.enabled", "true"))) {
            return null;
        }
        Set<String> images = new LinkedHashSet<>();
        for (String item : value.split(",", -1)) {
            String image = item.trim();
            if (!image.matches("[a-z0-9][a-z0-9./:_-]*@sha256:[0-9a-f]{64}")) {
                LOG.warn("[cacheteria] image prefetch requires digest-pinned image names");
                return null;
            }
            images.add(image);
        }
        return new ImagePrefetch(images);
    }

    ImagePrefetch(Set<String> images) {
        worker = new Thread(
                () -> {
                    try {
                        for (String image : images) {
                            if (!docker("inspect", image)) {
                                long start = System.nanoTime();
                                if (docker("pull", image)) {
                                    LOG.info(
                                            "[cacheteria] image prefetched in {} ms",
                                            (System.nanoTime() - start) / 1_000_000);
                                } else {
                                    LOG.warn(
                                            "[cacheteria] image prefetch failed; leaving image resolution to Testcontainers");
                                }
                            }
                        }
                    } catch (IOException e) {
                        LOG.warn("[cacheteria] Docker prefetch unavailable: {}", e.getMessage());
                    } catch (InterruptedException e) {
                        Thread.currentThread().interrupt();
                    }
                },
                "cacheteria-prefetch");
        worker.setDaemon(true);
        worker.start();
    }

    private static boolean docker(String command, String image) throws IOException, InterruptedException {
        if (Thread.interrupted()) {
            throw new InterruptedException();
        }
        Process process = new ProcessBuilder("docker", "image", command, image)
                .redirectErrorStream(true)
                .redirectOutput(ProcessBuilder.Redirect.DISCARD)
                .start();
        try {
            return process.waitFor(2, TimeUnit.MINUTES) && process.exitValue() == 0;
        } finally {
            if (process.isAlive()) {
                process.destroyForcibly();
            }
        }
    }

    @Override
    public void close() {
        worker.interrupt();
    }
}
