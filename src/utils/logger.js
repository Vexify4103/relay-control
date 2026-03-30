function write(level, message, error) {
  const timestamp = new Date().toISOString();
  const prefix = `[${timestamp}] [${level}]`;

  if (error) {
    console.error(prefix, message, error);
    return;
  }

  if (level === "WARN") {
    console.warn(prefix, message);
    return;
  }

  console.log(prefix, message);
}

const logger = {
  info(message) {
    write("INFO", message);
  },
  warn(message) {
    write("WARN", message);
  },
  error(message, error) {
    write("ERROR", message, error);
  },
};

module.exports = { logger };
