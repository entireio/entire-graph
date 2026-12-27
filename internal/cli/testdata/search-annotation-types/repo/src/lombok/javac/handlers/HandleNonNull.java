package lombok.javac.handlers;

import lombok.NonNull;
import lombok.Generated;

@Generated
public class HandleNonNull {
    public static final int MAX_CHECKS = 3;

    @NonNull
    private String field;

    public void handle(Object node) {
        if (node == null) {
            throw new IllegalStateException("NonNull on a primitive array field is not supported");
        }
        for (int i = 0; i < MAX_CHECKS; i++) {
            checkArray(node);
        }
    }

    private void checkArray(Object node) {
    }
}
