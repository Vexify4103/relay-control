const { AttachmentBuilder } = require("discord.js");
const { getDestination } = require("./destination");
const {
  batchFiles,
  formatAttachmentFallback,
  sanitizeContent,
  splitContent,
} = require("../utils/messageFormatter");

async function forwardMessage(client, message) {
  const destination = await getDestination(client);
  const attachmentResult = await collectAttachments(client, message);

  if (
    destination.supportsForward &&
    client.config.forwardOnAttachmentFallback &&
    attachmentResult.fallbackLinks.length > 0
  ) {
    try {
      await destination.forwardMessage(message);
      return;
    } catch (error) {
      client.logger.warn(`Original message forward failed: ${error.message}`);
    }
  }

  let content = sanitizeContent(message.content);

  if (attachmentResult.fallbackLinks.length > 0) {
    const fallbackText = [
      "**Attachments too large or unavailable:**",
      ...attachmentResult.fallbackLinks,
    ].join("\n");

    content = content ? `${content}\n\n${fallbackText}` : fallbackText;
  }

  const chunks = splitContent(content);

  for (const chunk of chunks) {
    await destination.send({ content: chunk });
  }

  const fileBatches = batchFiles(
    attachmentResult.files,
    client.config.maxUploadBytes
  );

  for (const batch of fileBatches) {
    await destination.send({ files: batch.map((item) => item.builder) });
  }
}

async function collectAttachments(client, message) {
  const files = [];
  const fallbackLinks = [];

  for (const attachment of message.attachments.values()) {
    if (!attachment.url) {
      continue;
    }

    if (attachment.size > client.config.maxUploadBytes) {
      fallbackLinks.push(formatAttachmentFallback(attachment));
      continue;
    }

    try {
      const response = await fetch(attachment.url);

      if (!response.ok) {
        throw new Error(`HTTP ${response.status}`);
      }

      const arrayBuffer = await response.arrayBuffer();
      const buffer = Buffer.from(arrayBuffer);

      files.push({
        builder: new AttachmentBuilder(buffer, {
          name: attachment.name || `attachment-${files.length + 1}`,
        }),
        size: buffer.length,
      });
    } catch (error) {
      client.logger.warn(
        `Failed to fetch attachment "${attachment.name || attachment.id}": ${error.message}`
      );
      fallbackLinks.push(formatAttachmentFallback(attachment));
    }
  }

  return { files, fallbackLinks };
}

module.exports = { forwardMessage };
