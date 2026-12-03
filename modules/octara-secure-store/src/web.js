const DATABASE = "octara.secure_store";
const KEY = "aes-gcm";
const KEY_STORE = "keys";
const SECRET_STORE = "secrets";

function openDatabase() {
    return new Promise((resolve, reject) => {
        if (!globalThis.indexedDB || !globalThis.crypto?.subtle) {
            reject(new DOMException("Secure storage requires IndexedDB and Web Crypto", "NotSupportedError"));
            return;
        }
        const request = indexedDB.open(DATABASE, 1);
        let blocked = false;
        request.onblocked = () => {
            blocked = true;
            reject(new DOMException("Secure store database is busy", "InvalidStateError"));
        };
        request.onerror = () => reject(request.error);
        request.onupgradeneeded = () => {
            request.result.createObjectStore(KEY_STORE);
            request.result.createObjectStore(SECRET_STORE);
        };
        request.onsuccess = () => {
            const db = request.result;
            if (blocked) {
                db.close();
                return;
            }
            db.onversionchange = () => db.close();
            resolve(db);
        };
    });
}

async function withDatabase(operation) {
    const db = await openDatabase();
    try {
        return await operation(db);
    } finally {
        db.close();
    }
}

// Return a value only after the transaction commits. Any follow-up write must be
// queued inside the request callback, while IndexedDB still has an active transaction.
function transact(db, name, mode, start, finish) {
    return new Promise((resolve, reject) => {
        const tx = db.transaction(name, mode);
        const store = tx.objectStore(name);
        let value;
        tx.oncomplete = () => resolve(value);
        tx.onabort = () => reject(tx.error);
        const request = start(store);
        request.onsuccess = () => {
            try {
                value = finish ? finish(store, request.result) : request.result;
            } catch (error) {
                reject(error);
                tx.abort();
            }
        };
    });
}

function validateKey(key) {
    if (key !== undefined && (!(key instanceof CryptoKey) || key.extractable || key.algorithm.name !== "AES-GCM")) {
        throw new Error("Invalid secure store key");
    }
    return key;
}

function storedKey(db) {
    return transact(db, KEY_STORE, "readonly", store => store.get(KEY)).then(validateKey);
}

async function encryptionKey(db) {
    const existing = await storedKey(db);
    if (existing) return existing;

    const candidate = await crypto.subtle.generateKey({ name: "AES-GCM", length: 256 }, false, ["encrypt", "decrypt"]);
    // A readwrite transaction serializes key creation between tabs. Do the
    // asynchronous key generation first so it cannot auto-close this transaction.
    return transact(db, KEY_STORE, "readwrite", store => store.get(KEY), (store, key) => {
        if (key !== undefined) return validateKey(key);
        store.add(candidate, KEY);
        return candidate;
    });
}

function algorithm(identity, iv) {
    const additionalData = new TextEncoder().encode(JSON.stringify(identity));
    return { name: "AES-GCM", iv, additionalData };
}

export async function setSecret(service, account, secret) {
    const identity = [service, account];
    try {
        await withDatabase(async db => {
            const key = await encryptionKey(db);
            const iv = crypto.getRandomValues(new Uint8Array(12));
            const ciphertext = await crypto.subtle.encrypt(algorithm(identity, iv), key, secret);
            await transact(db, SECRET_STORE, "readwrite", store => store.put({ iv, ciphertext }, identity));
        });
    } finally {
        secret.fill(0);
    }
}

export async function getSecret(service, account) {
    const identity = [service, account];
    return withDatabase(async db => {
        const record = await transact(db, SECRET_STORE, "readonly", store => store.get(identity));
        if (record === undefined) return undefined;
        const key = await storedKey(db);
        if (key === undefined) throw new Error("Secure store key is missing");
        return crypto.subtle.decrypt(algorithm(identity, record.iv), key, record.ciphertext);
    });
}

export async function deleteSecret(service, account) {
    const identity = [service, account];
    return withDatabase(db => transact(db, SECRET_STORE, "readwrite", store => store.getKey(identity), (store, key) => {
        if (key === undefined) return false;
        store.delete(identity);
        return true;
    }));
}
