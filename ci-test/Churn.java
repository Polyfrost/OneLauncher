public class Churn {
    static volatile boolean stop;

    public static void main(String[] args) throws Exception {
        for (int i = 0; i < 8; i++) {
            Thread spawner = new Thread(() -> {
                while (!stop) {
                    Thread[] batch = new Thread[8];
                    for (int j = 0; j < batch.length; j++) {
                        (batch[j] = new Thread(() -> {})).start();
                    }
                    for (Thread thread : batch) {
                        try {
                            thread.join();
                        } catch (InterruptedException e) {
                            return;
                        }
                    }
                }
            });
            spawner.setDaemon(true);
            spawner.start();
        }
        Thread.sleep(200);
        System.load(args[0]);
        Thread.sleep(200);
        stop = true;
        System.out.println("loaded");
    }
}
