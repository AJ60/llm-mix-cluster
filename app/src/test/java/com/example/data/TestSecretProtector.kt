package com.example.data

/**
 * Reversible non-Android test double. Values still get a non-plaintext marker so
 * tests can assert that storage does not contain the raw secret.
 */
class TestSecretProtector : SecretProtector {
    override fun protect(plaintext: String): String =
        if (plaintext.isEmpty()) "" else "test:" + plaintext

    override fun unprotect(stored: String): String =
        if (stored.startsWith("test:")) stored.removePrefix("test:") else stored
}
