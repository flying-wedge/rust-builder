import http from "k6/http";
import { check, sleep } from "k6";

const baseUrl = __ENV.BASE_URL || "http://127.0.0.1:3000/api/v1";
const json = { "Content-Type": "application/json" };

export const options = {
  scenarios: {
    reads: {
      executor: "constant-vus",
      vus: 10,
      duration: "30s",
      exec: "read",
    },
    writes: {
      executor: "constant-vus",
      vus: 2,
      duration: "30s",
      exec: "write",
      startTime: "5s",
    },
  },
  thresholds: {
    http_req_failed: ["rate<0.01"],
    http_req_duration: ["p(95)<500"],
    "http_req_duration{scenario:writes}": ["p(95)<800"],
  },
};

export function read() {
  const list = http.get(`${baseUrl}/customers?limit=50`);
  check(list, {
    "list returns 200": (response) => response.status === 200,
    "list returns JSON": (response) =>
      String(response.headers["Content-Type"]).includes("application/json"),
  });

  const stats = http.get(`${baseUrl}/customers/stats`);
  check(stats, {
    "stats returns 200": (response) => response.status === 200,
  });

  sleep(1);
}

export function write() {
  const email = `load-${__VU}-${__ITER}-${Date.now()}@example.com`;
  const created = http.post(
    `${baseUrl}/customers`,
    JSON.stringify({
      firstName: "Load",
      lastName: `User${__VU}`,
      email,
      status: "lead",
    }),
    { headers: json },
  );
  check(created, { "create returns 201": (response) => response.status === 201 });
  if (created.status !== 201) {
    sleep(1);
    return;
  }

  const customer = created.json();
  const patched = http.patch(
    `${baseUrl}/customers/${customer.id}`,
    JSON.stringify({ status: "active" }),
    {
      headers: {
        ...json,
        "If-Match": `"${customer.version}"`,
      },
    },
  );
  check(patched, { "patch returns 200": (response) => response.status === 200 });

  const version =
    patched.status === 200 ? patched.json().version : customer.version;
  const deleted = http.del(
    `${baseUrl}/customers/${customer.id}`,
    null,
    {
      headers: {
        ...json,
        "If-Match": `"${version}"`,
      },
    },
  );
  check(deleted, { "delete returns 204": (response) => response.status === 204 });

  sleep(1);
}
