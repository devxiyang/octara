const databaseName = "octara.storage";
const storeName = "entries";

function openDatabase() {
    return new Promise((resolve, reject) => {
        if (!globalThis.indexedDB) {
            reject(new DOMException("IndexedDB is unavailable", "NotSupportedError"));
            return;
        }
        const request = indexedDB.open(databaseName, 1);
        let blocked = false;
        request.onupgradeneeded = () => request.result.createObjectStore(storeName);
        request.onerror = () => reject(request.error);
        request.onblocked = () => {
            blocked = true;
            reject(new DOMException("Storage database is busy", "InvalidStateError"));
        };
        request.onsuccess = () => {
            const database = request.result;
            if (blocked) {
                database.close();
                return;
            }
            database.onversionchange = () => database.close();
            resolve(database);
        };
    });
}

async function transact(mode, prepare) {
    const database = await openDatabase();
    try {
        return await new Promise((resolve, reject) => {
            const options = mode === "readwrite" ? { durability: "strict" } : undefined;
            const transaction = database.transaction(storeName, mode, options);
            transaction.onabort = () => reject(transaction.error ?? new DOMException("Storage transaction aborted", "AbortError"));
            try {
                const result = prepare(transaction.objectStore(storeName));
                transaction.oncomplete = () => {
                    try {
                        resolve(result());
                    } catch (error) {
                        reject(error);
                    }
                };
            } catch (error) {
                transaction.abort();
                reject(error);
            }
        });
    } finally {
        database.close();
    }
}

function entries(namespace) {
    // Keys are [namespace, string]. Array keys sort after every string key.
    return IDBKeyRange.bound([namespace], [namespace, []], false, true);
}

export async function storage_get(namespace, key) {
    return transact("readonly", (store) => {
        const request = store.get([namespace, key]);
        return () => request.result;
    });
}

export async function storage_set(namespace, key, value) {
    return transact("readwrite", (store) => {
        const request = store.put(value, [namespace, key]);
        return () => request.result;
    });
}

export async function storage_delete(namespace, key) {
    return transact("readwrite", (store) => {
        const address = [namespace, key];
        const count = store.count(address);
        store.delete(address);
        return () => count.result !== 0;
    });
}

export async function storage_keys(namespace) {
    return transact("readonly", (store) => {
        const request = store.getAllKeys(entries(namespace));
        return () => request.result.map(([, key]) => key);
    });
}

export async function storage_clear(namespace) {
    return transact("readwrite", (store) => {
        const request = store.delete(entries(namespace));
        return () => request.result;
    });
}
