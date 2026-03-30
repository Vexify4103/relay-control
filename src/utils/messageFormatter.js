const MAX_CONTENT_LENGTH = 2000;
const MAX_FILES_PER_MESSAGE = 10;

function sanitizeContent(content) {
  if (!content) {
    return "";
  }

  return content
    .replace(/<@&\d+>/g, "")
    .replace(/<@!?\d+>/g, "")
    .replace(/@everyone/g, "@\u200beveryone")
    .replace(/@here/g, "@\u200bhere")
    .replace(/\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g, "[$1](<$2>)")
    .replace(/(?<![<\[])(https?:\/\/[^\s>]+)(?![>\]])/g, "<$1>")
    .replace(/\n{3,}/g, "\n\n")
    .trim();
}

function splitContent(content) {
  if (!content) {
    return [];
  }

  const chunks = [];
  let remaining = content;

  while (remaining.length > 0) {
    let chunk = remaining.slice(0, MAX_CONTENT_LENGTH);

    if (remaining.length > MAX_CONTENT_LENGTH) {
      const lastBreak = chunk.lastIndexOf("\n");

      if (lastBreak > 0) {
        chunk = chunk.slice(0, lastBreak);
      }
    }

    chunks.push(chunk);
    remaining = remaining.slice(chunk.length).trimStart();
  }

  return chunks;
}

function batchFiles(files, maxUploadBytes) {
  const batches = [];
  let currentBatch = [];
  let currentBatchSize = 0;

  for (const file of files) {
    const wouldOverflowFileCount =
      currentBatch.length >= MAX_FILES_PER_MESSAGE;
    const wouldOverflowSize =
      currentBatch.length > 0 &&
      currentBatchSize + file.size > maxUploadBytes;

    if (wouldOverflowFileCount || wouldOverflowSize) {
      batches.push(currentBatch);
      currentBatch = [];
      currentBatchSize = 0;
    }

    currentBatch.push(file);
    currentBatchSize += file.size;
  }

  if (currentBatch.length > 0) {
    batches.push(currentBatch);
  }

  return batches;
}

function formatAttachmentFallback(attachment) {
  const name = attachment.name || "attachment";
  return `<${attachment.url}> (${name})`;
}

module.exports = {
  batchFiles,
  formatAttachmentFallback,
  sanitizeContent,
  splitContent,
};
