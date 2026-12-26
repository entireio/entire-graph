program main
    use ledger, only: record => post, &
                      total => amount
    integer :: n
    n = total(20)
    call record(n)
    call AUDIT(n)
end program main
