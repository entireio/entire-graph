`Child.pay` calls the unqualified `audit()`, which is inherited from `Base`
(Child extends Base). No CALLS edge is emitted. The unrelated `Other.audit` is
the only other candidate, but it is not an ancestor. Correct output would show
CALLS Child.pay -> Base.audit.

check: lacks CALLS Java:Child.java:method:Child.pay -> Java:Base.java:method:Base.audit
