package app;

import lib.BaseFlow;
import lib.TokenVerifier;

public class LoginFlow extends BaseFlow {
    public boolean login(TokenVerifier verifier, String token) {
        return verifier.verifyToken(token);
    }
}
