Inside the let block, descend refers to f. Passing x to the callback
should not produce a data flow to the module method Steps.descend.
The full profile omits the call edge but still reports that flow.
check: shows DATA_FLOWS Julia:walk.jl:method:Steps.with_callback -> Julia:walk.jl:method:Steps.descend
