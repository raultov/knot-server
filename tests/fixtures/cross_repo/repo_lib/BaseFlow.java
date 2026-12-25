package lib;

public class BaseFlow {
    public boolean selfCheck(TokenVerifier verifier) {
        return verifier.verifyToken("library");
    }
}
