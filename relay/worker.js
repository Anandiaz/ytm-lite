const GUEST_TIMEOUT_MS = 20_000;
const HOST_TIMEOUT_MS = 60_000;
const IDLE_CLEANUP_MS = 2 * 60 * 60 * 1000;
const MAX_GUESTS = 16;

const JSON_HEADERS = {
  "content-type": "application/json; charset=utf-8",
  "cache-control": "no-store",
  "access-control-allow-origin": "*",
  "access-control-allow-methods": "GET, POST, OPTIONS",
  "access-control-allow-headers": "content-type",
};

function jsonResponse(body, status = 200) {
  return new Response(JSON.stringify(body), { status, headers: JSON_HEADERS });
}

function sanitizeName(raw, fallback) {
  if (typeof raw !== "string") return fallback;
  const cleaned = raw.trim().replace(/[\u0000-\u001f\u007f]/g, "").slice(0, 32);
  return cleaned.length > 0 ? cleaned : fallback;
}

export class ListenRoom {
  constructor(state) {
    this.state = state;
    this.room = null; // { hostToken, hostName, sync, guests: Map<string, number>, updatedAt }
  }

  pruneGuests(now) {
    if (!this.room) return;
    for (const [name, lastSeen] of this.room.guests.entries()) {
      if (now - lastSeen > GUEST_TIMEOUT_MS) {
        this.room.guests.delete(name);
      }
    }
  }

  memberList() {
    if (!this.room) return [];
    return [this.room.hostName, ...this.room.guests.keys()];
  }

  uniqueGuestName(base) {
    if (!this.room) return base;
    let candidate = base;
    let idx = 2;
    while (candidate === this.room.hostName || this.room.guests.has(candidate)) {
      candidate = `${base} (${idx})`;
      idx += 1;
    }
    return candidate;
  }

  async scheduleCleanup(now) {
    try {
      await this.state.storage.setAlarm(now + IDLE_CLEANUP_MS);
    } catch {
      // Best-effort alarm scheduling.
    }
  }

  async alarm() {
    if (!this.room || Date.now() - this.room.updatedAt > HOST_TIMEOUT_MS) {
      this.room = null;
    } else {
      await this.scheduleCleanup(Date.now());
    }
  }

  async fetch(request) {
    if (request.method === "OPTIONS") {
      return new Response(null, { status: 204, headers: JSON_HEADERS });
    }

    const url = new URL(request.url);
    const parts = url.pathname.split("/").filter(Boolean);
    const action = parts[parts.length - 1] || "";
    const now = Date.now();

    if (this.room && now - this.room.updatedAt > HOST_TIMEOUT_MS) {
      this.room = null;
    }

    if (request.method === "POST" && action === "host") {
      let body;
      try {
        body = await request.json();
      } catch {
        return jsonResponse({ ok: false, error: "JSON tidak valid" }, 400);
      }

      const hostToken = typeof body.host_token === "string" ? body.host_token.trim() : "";
      if (hostToken.length < 8 || hostToken.length > 64) {
        return jsonResponse({ ok: false, error: "Token host tidak valid" }, 400);
      }
      const hostName = sanitizeName(body.host_name, "Host");
      const sync = body.sync && typeof body.sync === "object" ? body.sync : null;

      if (!this.room) {
        this.room = {
          hostToken,
          hostName,
          sync,
          guests: new Map(),
          updatedAt: now,
        };
      } else {
        if (this.room.hostToken !== hostToken) {
          return jsonResponse({ ok: false, error: "Kode room sudah dipakai host lain" }, 403);
        }
        this.room.hostName = hostName;
        if (sync !== null) {
          this.room.sync = sync;
        }
        this.room.updatedAt = now;
      }

      this.pruneGuests(now);
      await this.scheduleCleanup(now);
      return jsonResponse({ ok: true, members: this.memberList() });
    }

    if (request.method === "POST" && action === "join") {
      if (!this.room) {
        return jsonResponse({ ok: false, error: "Room tidak ditemukan" }, 404);
      }
      let body = {};
      try {
        body = await request.json();
      } catch {
        // Allow empty body.
      }
      this.pruneGuests(now);
      if (this.room.guests.size >= MAX_GUESTS) {
        return jsonResponse({ ok: false, error: "Room sudah penuh (maks 16)" }, 403);
      }
      const baseName = sanitizeName(body.name, "Pendengar");
      const assignedName = this.uniqueGuestName(baseName);
      this.room.guests.set(assignedName, now);
      return jsonResponse({
        ok: true,
        name: assignedName,
        members: this.memberList(),
        sync: this.room.sync,
      });
    }

    if (request.method === "GET" && action === "state") {
      if (!this.room) {
        return jsonResponse({ ok: false, error: "Room sudah ditutup" }, 404);
      }
      const name = sanitizeName(url.searchParams.get("name"), "");
      if (name && name !== this.room.hostName && this.room.guests.has(name)) {
        this.room.guests.set(name, now);
      }
      this.pruneGuests(now);
      return jsonResponse({
        ok: true,
        members: this.memberList(),
        sync: this.room.sync,
      });
    }

    if (request.method === "POST" && action === "leave") {
      if (!this.room) {
        return jsonResponse({ ok: true });
      }
      let body = {};
      try {
        body = await request.json();
      } catch {
        return jsonResponse({ ok: true });
      }
      const hostToken = typeof body.host_token === "string" ? body.host_token.trim() : "";
      if (hostToken && hostToken === this.room.hostToken) {
        this.room = null;
        return jsonResponse({ ok: true });
      }
      const name = sanitizeName(body.name, "");
      if (name) {
        this.room.guests.delete(name);
      }
      return jsonResponse({ ok: true });
    }

    return jsonResponse({ ok: false, error: "Endpoint tidak ditemukan" }, 404);
  }
}

export default {
  async fetch(request, env) {
    if (request.method === "OPTIONS") {
      return new Response(null, { status: 204, headers: JSON_HEADERS });
    }

    const url = new URL(request.url);
    const match = url.pathname.match(/^\/room\/([A-Za-z0-9]{4,16})\/(host|join|state|leave)$/);
    if (!match) {
      return jsonResponse({ ok: true, service: "ytm-rust-relay" });
    }

    const roomCode = match[1].toUpperCase();
    const id = env.LISTEN_ROOMS.idFromName(roomCode);
    const stub = env.LISTEN_ROOMS.get(id);
    return stub.fetch(request);
  },
};
