module ledger
    implicit none
    type, public :: entry
        integer :: units
    end type entry
    interface check
        module procedure amount
    end interface
contains
    pure integer function amount(x)
        integer, intent(in) :: x
        amount = x + 1
    end function amount
    subroutine post(x)
        integer :: x
        x = amount(x)
    end subroutine post
end module ledger
