'require_relative 'animal'' resolves to external:import:animal although
animal.rb exists in the fixture, and Dog < Animal produces no EXTENDS edge.
Expect IMPORTS file:dog.rb -> file:animal.rb and EXTENDS Dog -> Animal.

check: lacks IMPORTS file:dog.rb -> file:animal.rb
check: lacks EXTENDS Ruby:dog.rb:class:Dog -> Ruby:animal.rb:class:Animal
