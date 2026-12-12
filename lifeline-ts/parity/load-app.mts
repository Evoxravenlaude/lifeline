// Imports the app exactly like src/index.ts does (same order), without running main().
import "@grammyjs/runner";
import "../src/modules/index.js";
import "../src/channels/email.js";
import "../src/core/config.js";
import "../src/core/db.js";
import "../src/core/log.js";
import "../src/core/scheduler.js";
import "../src/core/dispatch.js";
import "../src/core/handler.js";
import "../src/telegram/bot.js";
import "../src/web/server.js";
import "../src/channels/sms.js";
import "../src/channels/imessage.js";
import "../src/modules/trading.js";
import "../src/modules/prices.js";
import "../src/intent/providers.js";
import "../src/core/plugins.js";
