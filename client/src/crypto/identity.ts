import { ed25519, x25519 } from '@noble/curves/ed25519';
import { hkdf } from '@noble/hashes/hkdf';
import { hmac } from '@noble/hashes/hmac';
import { sha256 } from '@noble/hashes/sha256';

const DB_NAME = 'pocketdesk_keystore_v1';
const STORE_NAME = 'keys';
const IDENTITY_KEY = 'client_identity';
const PAIRED_HOSTS_KEY = 'paired_hosts';

export interface ClientIdentity {
  deviceId: string;
  deviceName: string;
  ed25519PrivB64: string;
  ed25519PubB64: string;
}

export interface PairedHostRecord {
  hostId: string;
  hostName: string;
  endpoint: string;
  endpoints?: string[];
  spkiSha256: string;
  hostEd25519Pub: string;
  pairedAtMs: number;
}

export interface PairPayload {
  version: number;
  host_id: string;
  host_name: string;
  endpoints: string[];
  spki_sha256: string;
  host_ed25519_pub: string;
  host_x25519_pub: string;
  pairing_nonce: string;
  expires_at_ms: number;
}

const enc = new TextEncoder();

export function bytesToB64(bytes: Uint8Array): string {
  let bin = '';
  for (let i = 0; i < bytes.length; i++) bin += String.fromCharCode(bytes[i]);
  return btoa(bin);
}

export function b64ToBytes(b64: string): Uint8Array {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

export function b64UrlToBytes(b64url: string): Uint8Array {
  const norm = b64url.replace(/-/g, '+').replace(/_/g, '/');
  const pad = norm.length % 4 === 0 ? '' : '='.repeat(4 - (norm.length % 4));
  return b64ToBytes(norm + pad);
}

export function bytesToHex(bytes: Uint8Array): string {
  return Array.from(bytes)
    .map((b) => b.toString(16).padStart(2, '0'))
    .join('');
}

function openDb(): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const req = indexedDB.open(DB_NAME, 1);
    req.onupgradeneeded = () => {
      const db = req.result;
      if (!db.objectStoreNames.contains(STORE_NAME)) {
        db.createObjectStore(STORE_NAME);
      }
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
}

async function idbGet<T>(key: string): Promise<T | null> {
  try {
    const db = await openDb();
    return await new Promise((resolve, reject) => {
      const tx = db.transaction(STORE_NAME, 'readonly');
      const req = tx.objectStore(STORE_NAME).get(key);
      req.onsuccess = () => resolve((req.result as T | undefined) ?? null);
      req.onerror = () => reject(req.error);
    });
  } catch {
    const raw = sessionStorage.getItem(key);
    return raw ? (JSON.parse(raw) as T) : null;
  }
}

async function idbSet<T>(key: string, val: T): Promise<void> {
  try {
    const db = await openDb();
    await new Promise<void>((resolve, reject) => {
      const tx = db.transaction(STORE_NAME, 'readwrite');
      tx.objectStore(STORE_NAME).put(val, key);
      tx.oncomplete = () => resolve();
      tx.onerror = () => reject(tx.error);
    });
  } catch {
    sessionStorage.setItem(key, JSON.stringify(val));
  }
}

export async function getOrCreateIdentity(deviceName?: string): Promise<ClientIdentity> {
  const existing = await idbGet<ClientIdentity>(IDENTITY_KEY);
  if (existing) {
    if (deviceName && deviceName !== existing.deviceName) {
      const updated = { ...existing, deviceName };
      await idbSet(IDENTITY_KEY, updated);
      return updated;
    }
    return existing;
  }
  const { secretKey, publicKey } = ed25519.keygen();
  const deviceId = bytesToHex(sha256(publicKey).subarray(0, 16));
  const identity: ClientIdentity = {
    deviceId,
    deviceName: deviceName || detectMobileLabel(),
    ed25519PrivB64: bytesToB64(secretKey),
    ed25519PubB64: bytesToB64(publicKey),
  };
  await idbSet(IDENTITY_KEY, identity);
  return identity;
}

export async function listPairedHosts(): Promise<PairedHostRecord[]> {
  return (await idbGet<PairedHostRecord[]>(PAIRED_HOSTS_KEY)) ?? [];
}

export async function savePairedHost(record: PairedHostRecord): Promise<void> {
  const list = await listPairedHosts();
  const filtered = list.filter((h) => h.hostId !== record.hostId);
  filtered.unshift(record);
  await idbSet(PAIRED_HOSTS_KEY, filtered);
}

export async function removePairedHost(hostId: string): Promise<void> {
  const list = await listPairedHosts();
  await idbSet(
    PAIRED_HOSTS_KEY,
    list.filter((h) => h.hostId !== hostId)
  );
}

export interface ParsedPairingInput {
  payload: PairPayload;
  pin?: string;
}

export function parsePairingInput(raw: string): ParsedPairingInput {
  const trimmed = raw.trim();
  if (trimmed.startsWith('pocketdesk://')) {
    const url = new URL(trimmed.replace('pocketdesk://', 'https://pocketdesk.local/'));
    const data = url.searchParams.get('data') ?? url.searchParams.get('pair');
    if (!data) throw new Error('Missing pairing data parameter in QR URI');
    const jsonBytes = b64UrlToBytes(data);
    const payload = JSON.parse(new TextDecoder().decode(jsonBytes)) as PairPayload;
    const pin = url.searchParams.get('pin') ?? undefined;
    return { payload, pin };
  }
  if (trimmed.startsWith('https://') || trimmed.startsWith('http://')) {
    const url = new URL(trimmed);
    const hashParams = new URLSearchParams(url.hash.replace(/^#/, ''));
    const data =
      hashParams.get('pair') ??
      hashParams.get('data') ??
      url.searchParams.get('pair') ??
      url.searchParams.get('data');
    if (!data) throw new Error('Missing pairing data in URL');
    const jsonBytes = b64UrlToBytes(data);
    const payload = JSON.parse(new TextDecoder().decode(jsonBytes)) as PairPayload;
    const pin = hashParams.get('pin') ?? url.searchParams.get('pin') ?? undefined;
    return { payload, pin };
  }
  const parsed = JSON.parse(trimmed) as PairPayload & { pin?: string };
  const { pin, ...payload } = parsed;
  return { payload: payload as PairPayload, pin };
}

export async function completePairing(
  payload: PairPayload,
  pin: string,
  identity: ClientIdentity,
  endpointOverride?: string
): Promise<PairedHostRecord> {
  const origin = typeof window !== 'undefined' ? window.location.origin : '';
  const targetEndpoint =
    endpointOverride?.trim() ||
    (origin && payload.endpoints.includes(origin) ? origin : payload.endpoints[0]) ||
    origin;
  const proof = buildPairProof(payload, pin, identity);

  const res = await fetch(`${targetEndpoint.replace(/\/$/, '')}/api/pair/complete`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(proof),
  });
  const json = await res.json();
  if (!res.ok || !json.accepted) {
    throw new Error(json.reason || 'Pairing rejected by host');
  }

  const endpoints = Array.from(
    new Set(
      [targetEndpoint, ...payload.endpoints].filter(
        (u) => Boolean(u) && !u.includes('127.0.0.1') && !u.includes('localhost')
      )
    )
  );

  const record: PairedHostRecord = {
    hostId: payload.host_id,
    hostName: payload.host_name,
    endpoint: targetEndpoint,
    endpoints: endpoints.length > 0 ? endpoints : [targetEndpoint],
    spkiSha256: payload.spki_sha256,
    hostEd25519Pub: payload.host_ed25519_pub,
    pairedAtMs: Date.now(),
  };
  await savePairedHost(record);
  return record;
}

export function buildPairProof(
  payload: PairPayload,
  pin: string,
  identity: ClientIdentity
) {
  const clientXPriv = x25519.utils.randomSecretKey();
  const clientXPub = x25519.getPublicKey(clientXPriv);
  const hostXPub = b64ToBytes(payload.host_x25519_pub);
  const shared = x25519.getSharedSecret(clientXPriv, hostXPub);

  const pinBytes = enc.encode(pin.trim());
  const ikm = new Uint8Array(shared.length + pinBytes.length);
  ikm.set(shared, 0);
  ikm.set(pinBytes, shared.length);

  const pairKey = hkdf(
    sha256,
    ikm,
    enc.encode(payload.pairing_nonce),
    enc.encode('pocketdesk-pair-v1'),
    32
  );

  const clientEdPub = b64ToBytes(identity.ed25519PubB64);
  const spkiBytes = enc.encode(payload.spki_sha256);
  const nonceBytes = enc.encode(payload.pairing_nonce);
  const macInput = new Uint8Array(clientEdPub.length + spkiBytes.length + nonceBytes.length);
  macInput.set(clientEdPub, 0);
  macInput.set(spkiBytes, clientEdPub.length);
  macInput.set(nonceBytes, clientEdPub.length + spkiBytes.length);

  const pinMac = bytesToHex(hmac(sha256, pairKey, macInput));
  const transcript = `${payload.pairing_nonce}:${payload.spki_sha256}:${payload.host_x25519_pub}`;
  const clientSig = bytesToB64(
    ed25519.sign(enc.encode(transcript), b64ToBytes(identity.ed25519PrivB64))
  );

  return {
    pairing_nonce: payload.pairing_nonce,
    device_name: identity.deviceName,
    client_ed25519_pub: identity.ed25519PubB64,
    client_x25519_pub: bytesToB64(clientXPub),
    pin_mac: pinMac,
    client_sig: clientSig,
  };
}

export function verifyAndSignChallenge(
  challenge: {
    host_id: string;
    host_ed25519_pub: string;
    nonce_b64: string;
    timestamp_ms: number;
    spki_sha256: string;
    host_sig: string;
  },
  expectedHost: PairedHostRecord,
  identity: ClientIdentity
): string {
  if (challenge.host_id !== expectedHost.hostId) {
    throw new Error('Host identity mismatch during TLS challenge');
  }
  if (challenge.host_ed25519_pub !== expectedHost.hostEd25519Pub) {
    throw new Error('Host Ed25519 public key changed unexpectedly');
  }
  if (challenge.spki_sha256 !== expectedHost.spkiSha256) {
    throw new Error('TLS certificate SPKI pin mismatch — possible MITM');
  }

  const transcript = `${challenge.nonce_b64}:${challenge.host_id}:${challenge.timestamp_ms}:${challenge.spki_sha256}`;
  const transcriptBytes = enc.encode(transcript);
  const hostSigValid = ed25519.verify(
    b64ToBytes(challenge.host_sig),
    transcriptBytes,
    b64ToBytes(expectedHost.hostEd25519Pub)
  );
  if (!hostSigValid) {
    throw new Error('Host Ed25519 challenge signature verification failed');
  }

  return bytesToB64(ed25519.sign(transcriptBytes, b64ToBytes(identity.ed25519PrivB64)));
}

function detectMobileLabel(): string {
  const ua = navigator.userAgent;
  if (/iPhone/i.test(ua)) return 'iPhone PWA';
  if (/iPad/i.test(ua)) return 'iPad PWA';
  if (/Android/i.test(ua)) return 'Android Mobile';
  return 'Mobile Web Cockpit';
}
