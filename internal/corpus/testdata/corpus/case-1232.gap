Include resolution is inverted for the Ruby mixins. `include
Billing::Chargeable` yields INHERITS Invoice -> external:type:Chargeable,
although module Billing::Chargeable is defined in concerns.rb. Meanwhile
`extend ActiveSupport::Concern` is wrongly bound to the unrelated local module
`Concern` in concerns.rb. Correct output would link Invoice to
Billing::Chargeable and leave ActiveSupport::Concern external.

check: shows INHERITS Ruby:model.rb:class:Invoice -> external:type:Chargeable
check: shows INHERITS Ruby:model.rb:class:Invoice -> Ruby:concerns.rb:module:Concern
